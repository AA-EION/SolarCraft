// SPDX-License-Identifier: GPL-3.0-or-later
//! `.solarcraft` project files: one SQLite database in WAL mode with
//! `synchronous=FULL` (see docs/spikes/F-project-store.md). Every save is a
//! transaction that also appends to the change log, so autosave is implicit
//! and history/undo survive restarts.
use rusqlite::{params, Connection, OpenFlags, OptionalExtension, Transaction, TransactionBehavior};
use sha2::{Digest, Sha256};
use solarcraft_model::Project;
use std::path::Path;

pub const STORE_SCHEMA: &str = "solarcraft-store/1";

#[derive(Debug)]
pub enum StoreError { Sqlite(rusqlite::Error), Json(serde_json::Error), NotAProject(String), Missing(&'static str) }
impl std::fmt::Display for StoreError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Sqlite(e) => write!(f, "database error: {e}"),
            Self::Json(e) => write!(f, "project data error: {e}"),
            Self::NotAProject(s) => write!(f, "not a SolarCraft project: {s}"),
            Self::Missing(s) => write!(f, "missing {s}"),
        }
    }
}
impl std::error::Error for StoreError {}
impl From<rusqlite::Error> for StoreError { fn from(e: rusqlite::Error) -> Self { Self::Sqlite(e) } }
impl From<serde_json::Error> for StoreError { fn from(e: serde_json::Error) -> Self { Self::Json(e) } }
pub type Result<T> = std::result::Result<T, StoreError>;

pub struct Store { conn: Connection }

/// One step of a JSON path recorded for an unknown field.
#[derive(Debug, Clone)]
enum Step {
    Key(String),
    /// An array element matched by its string `id`.
    Id(String),
    /// An array element without an `id`, matched by position only while the array keeps its length.
    Index { at: usize, len: usize },
}

/// Copy object fields that the current schema does not know from the stored body into the body about
/// to be written. Unknown top-level fields travel in `Project::extra`; this keeps the nested ones
/// (written by a newer patch release or another tool). A field is unknown when decoding and
/// re-encoding the stored body drops it. It is written back only where its parent object still
/// exists and the new body has no value for that key, so edits, removals and replaced variants win.
/// Returns the body to write and whether it is free of unknown nested fields.
fn keep_nested_unknown_fields(before: &str, project: &Project) -> Result<(String, bool)> {
    let plain = || serde_json::to_string(project).map(|body| (body, true)).map_err(StoreError::from);
    let Ok(raw) = serde_json::from_str::<serde_json::Value>(before) else { return plain() };
    let Ok(known) = serde_json::from_value::<Project>(raw.clone()).and_then(serde_json::to_value) else { return plain() };
    let mut found = Vec::new();
    if let (Some(raw), Some(known)) = (raw.as_object(), known.as_object()) {
        // Top-level unknown fields are already carried by `Project::extra`.
        for (key, value) in raw {
            if let Some(decoded) = known.get(key) { collect_unknown(value, decoded, &mut vec![Step::Key(key.clone())], &mut found); }
        }
    }
    if found.is_empty() { return plain(); }
    let mut after = serde_json::to_value(project)?;
    for (path, key, value) in found { insert_at(&mut after, &path, key, value); }
    Ok((after.to_string(), false))
}

/// Marks a body as written by this version with no unknown nested fields (schema, version and body hash).
fn clean_marker(body: &str) -> String {
    format!("{}:{}:{}", solarcraft_model::SCHEMA_VERSION, env!("CARGO_PKG_VERSION"), sha256_hex(body.as_bytes()))
}

fn collect_unknown(raw: &serde_json::Value, known: &serde_json::Value, path: &mut Vec<Step>,
    found: &mut Vec<(Vec<Step>, String, serde_json::Value)>)
{
    use serde_json::Value;
    match (raw, known) {
        (Value::Object(raw), Value::Object(known)) => for (key, value) in raw {
            match known.get(key) {
                None => found.push((path.clone(), key.clone(), value.clone())),
                Some(decoded) => {
                    path.push(Step::Key(key.clone()));
                    collect_unknown(value, decoded, path, found);
                    path.pop();
                }
            }
        },
        (Value::Array(raw), Value::Array(known)) if raw.len() == known.len() => for (at, (value, decoded)) in raw.iter().zip(known).enumerate() {
            let step = match value.get("id").and_then(Value::as_str) {
                Some(id) => Step::Id(id.to_owned()),
                None => Step::Index { at, len: raw.len() },
            };
            path.push(step);
            collect_unknown(value, decoded, path, found);
            path.pop();
        },
        _ => {}
    }
}

fn insert_at(target: &mut serde_json::Value, path: &[Step], key: String, value: serde_json::Value) {
    use serde_json::Value;
    let mut node = target;
    for step in path {
        let next = match (step, node) {
            (Step::Key(k), Value::Object(map)) => map.get_mut(k),
            (Step::Id(id), Value::Array(items)) => items.iter_mut().find(|item| item.get("id").and_then(Value::as_str) == Some(id)),
            (Step::Index { at, len }, Value::Array(items)) if items.len() == *len => items.get_mut(*at),
            _ => None,
        };
        let Some(next) = next else { return };
        node = next;
    }
    if let Value::Object(map) = node { map.entry(key).or_insert(value); }
}

#[derive(Debug, Clone)]
pub struct Change { pub seq: i64, pub op: String, pub at_unix: i64 }

pub struct InitialBlob<'a> {
    pub kind: &'a str,
    pub media_type: &'a str,
    pub data: &'a [u8],
}

pub fn sha256_hex(data: &[u8]) -> String {
    Sha256::digest(data).iter().map(|b| format!("{b:02x}")).collect()
}

fn now() -> i64 { std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0) }

impl Store {
    fn configure(conn: &Connection) -> Result<()> {
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "synchronous", "FULL")?;
        conn.pragma_update(None, "foreign_keys", "ON")?;
        Ok(())
    }

    /// Create a new project file. Fails if the file exists.
    pub fn create(path: &Path, project: &Project) -> Result<Self> {
        Self::create_with_blobs(path, project, "create", &[])
    }

    /// Initialize one new file with the project and its source/asset blobs in one transaction.
    pub fn create_with_blobs(path: &Path, project: &Project, op: &str, blobs: &[InitialBlob<'_>]) -> Result<Self> {
        std::fs::OpenOptions::new().write(true).create_new(true).open(path)
            .map_err(|error| StoreError::NotAProject(format!("{}: {error}", path.display())))?;
        let result = Self::initialize(path, project, op, blobs);
        if result.is_err() { let _ = std::fs::remove_file(path); }
        result
    }

    fn initialize(path: &Path, project: &Project, op: &str, blobs: &[InitialBlob<'_>]) -> Result<Self> {
        let mut conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
        Self::configure(&conn)?;
        let tx = conn.transaction()?;
        tx.execute_batch(
            "CREATE TABLE meta(key TEXT PRIMARY KEY, value TEXT NOT NULL);
             CREATE TABLE project(id INTEGER PRIMARY KEY CHECK (id = 1), body TEXT NOT NULL, rev INTEGER NOT NULL);
             CREATE TABLE changes(seq INTEGER PRIMARY KEY AUTOINCREMENT, at_unix INTEGER NOT NULL, op TEXT NOT NULL, before TEXT);
             CREATE TABLE blobs(hash TEXT PRIMARY KEY, kind TEXT NOT NULL, media_type TEXT NOT NULL, data BLOB NOT NULL, created_unix INTEGER NOT NULL);",
        )?;
        tx.execute("INSERT INTO meta VALUES('schema', ?1)", [STORE_SCHEMA])?;
        tx.execute("INSERT INTO meta VALUES('application', 'SolarCraft')", [])?;
        let body = serde_json::to_string(project)?;
        tx.execute("INSERT INTO project(id, body, rev) VALUES(1, ?1, 1)", [&body])?;
        // A new project carries no unknown nested fields.
        tx.execute("INSERT INTO meta VALUES('nested_clean', ?1)", [clean_marker(&body)])?;
        tx.execute("INSERT INTO changes(at_unix, op, before) VALUES(?1, ?2, NULL)", params![now(), op])?;
        for blob in blobs { Self::insert_blob(&tx, blob.kind, blob.media_type, blob.data)?; }
        tx.commit()?;
        Ok(Store { conn })
    }

    pub fn open(path: &Path) -> Result<Self> {
        if !path.exists() { return Err(StoreError::NotAProject(format!("{} does not exist", path.display()))); }
        let conn = Connection::open(path)?;
        Self::configure(&conn)?;
        let schema: Option<String> = conn.query_row("SELECT value FROM meta WHERE key='schema'", [], |r| r.get(0)).optional().map_err(|_| StoreError::NotAProject(path.display().to_string()))?;
        match schema.as_deref() {
            Some(STORE_SCHEMA) => Ok(Store { conn }),
            Some(other) => Err(StoreError::NotAProject(format!("unsupported store schema {other}"))),
            None => Err(StoreError::NotAProject(path.display().to_string())),
        }
    }

    pub fn load(&self) -> Result<Project> {
        let body: String = self.conn.query_row("SELECT body FROM project WHERE id=1", [], |r| r.get(0))?;
        Self::decode(&body)
    }

    fn decode(body: &str) -> Result<Project> {
        let mut project: Project = serde_json::from_str(body)?;
        if project.schema_version > solarcraft_model::SCHEMA_VERSION {
            return Err(StoreError::NotAProject(format!(
                "project schema {} requires a newer SolarCraft version (this version supports {})",
                project.schema_version, solarcraft_model::SCHEMA_VERSION,
            )));
        }
        // Older revisions load through serde defaults; the next save writes the current revision.
        project.schema_version = project.schema_version.max(solarcraft_model::SCHEMA_VERSION);
        Ok(project)
    }

    /// Save the project as one transaction, recording `op` and the prior state for undo.
    pub fn save(&mut self, project: &Project, op: &str) -> Result<()> {
        let tx = self.conn.transaction()?;
        let before: String = tx.query_row("SELECT body FROM project WHERE id=1", [], |r| r.get(0))?;
        Self::save_change(&tx, project, op, before)?;
        tx.commit()?;
        Ok(())
    }

    /// Edit fields of the current revision within the same transaction as the write.
    pub fn update(&mut self, op: &str, edit: impl FnOnce(&mut Project)) -> Result<()> {
        let tx = self.conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let before: String = tx.query_row("SELECT body FROM project WHERE id=1", [], |r| r.get(0))?;
        let mut project = Self::decode(&before)?;
        edit(&mut project);
        Self::save_change(&tx, &project, op, before)?;
        tx.commit()?;
        Ok(())
    }

    fn save_change(tx: &Transaction<'_>, project: &Project, op: &str, before: String) -> Result<()> {
        // Skip the unknown-field scan when this version wrote `before` and found nothing to keep.
        let marker: Option<String> = tx.query_row("SELECT value FROM meta WHERE key='nested_clean'", [], |r| r.get(0)).optional()?;
        let (after, clean) = if marker.as_deref() == Some(clean_marker(&before).as_str()) {
            (serde_json::to_string(project)?, true)
        } else {
            keep_nested_unknown_fields(&before, project)?
        };
        if clean {
            tx.execute("INSERT INTO meta(key, value) VALUES('nested_clean', ?1) ON CONFLICT(key) DO UPDATE SET value=excluded.value", [clean_marker(&after)])?;
        } else {
            tx.execute("DELETE FROM meta WHERE key='nested_clean'", [])?;
        }
        if before != after {
            tx.execute("UPDATE project SET body=?1, rev=rev+1 WHERE id=1", [&after])?;
            tx.execute("INSERT INTO changes(at_unix, op, before) VALUES(?1, ?2, ?3)", params![now(), op, before])?;
            // Any new edit ends the redo chain.
            Self::ensure_redo(tx)?;
            tx.execute("DELETE FROM redo", [])?;
        }
        Ok(())
    }

    /// The redo stack: undone changes with the state they left (`base`) and the state they produced (`after`).
    /// Older files get the table on first use; versions that predate it ignore it (`redo` checks `base`).
    fn ensure_redo(tx: &Transaction<'_>) -> Result<()> {
        tx.execute_batch("CREATE TABLE IF NOT EXISTS redo(seq INTEGER PRIMARY KEY AUTOINCREMENT, at_unix INTEGER NOT NULL, op TEXT NOT NULL, base TEXT NOT NULL, after TEXT NOT NULL)")?;
        Ok(())
    }

    /// Undo the most recent change; returns the restored project.
    pub fn undo(&mut self) -> Result<Option<Project>> {
        let tx = self.conn.transaction()?;
        let current: String = tx.query_row("SELECT body FROM project WHERE id=1", [], |r| r.get(0))?;
        Self::decode(&current)?;
        let last: Option<(i64, String, Option<String>)> = tx.query_row("SELECT seq, op, before FROM changes ORDER BY seq DESC LIMIT 1", [], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).optional()?;
        let Some((seq, op, Some(before))) = last else { return Ok(None) };
        let restored = Self::decode(&before)?;
        Self::ensure_redo(&tx)?;
        tx.execute("INSERT INTO redo(at_unix, op, base, after) VALUES(?1, ?2, ?3, ?4)", params![now(), op, before, current])?;
        tx.execute("UPDATE project SET body=?1, rev=rev+1 WHERE id=1", [&before])?;
        tx.execute("DELETE FROM changes WHERE seq=?1", [seq])?;
        tx.commit()?;
        Ok(Some(restored))
    }

    /// Re-apply the most recently undone change; returns the restored project, or None when there is
    /// nothing to redo (also when the project changed since, which clears the stale redo chain).
    pub fn redo(&mut self) -> Result<Option<Project>> {
        let tx = self.conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        Self::ensure_redo(&tx)?;
        let current: String = tx.query_row("SELECT body FROM project WHERE id=1", [], |r| r.get(0))?;
        Self::decode(&current)?;
        let last: Option<(i64, String, String, String)> = tx.query_row("SELECT seq, op, base, after FROM redo ORDER BY seq DESC LIMIT 1", [], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))).optional()?;
        let Some((seq, op, base, after)) = last else { return Ok(None) };
        if base != current { tx.execute("DELETE FROM redo", [])?; tx.commit()?; return Ok(None); }
        let restored = Self::decode(&after)?;
        tx.execute("UPDATE project SET body=?1, rev=rev+1 WHERE id=1", [&after])?;
        tx.execute("INSERT INTO changes(at_unix, op, before) VALUES(?1, ?2, ?3)", params![now(), op, base])?;
        tx.execute("DELETE FROM redo WHERE seq=?1", [seq])?;
        tx.commit()?;
        Ok(Some(restored))
    }

    /// How many undone changes can be redone.
    pub fn redo_depth(&self) -> Result<usize> {
        let exists: bool = self.conn.query_row("SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='redo')", [], |r| r.get(0))?;
        if !exists { return Ok(0); }
        let current: String = self.conn.query_row("SELECT body FROM project WHERE id=1", [], |r| r.get(0))?;
        let top: Option<String> = self.conn.query_row("SELECT base FROM redo ORDER BY seq DESC LIMIT 1", [], |r| r.get(0)).optional()?;
        if top.as_deref() != Some(current.as_str()) { return Ok(0); }
        Ok(self.conn.query_row("SELECT COUNT(*) FROM redo", [], |r| r.get::<_, i64>(0))? as usize)
    }

    /// `schema_version` recorded in the stored project, read without decoding the whole project.
    pub fn project_schema_version(&self) -> Result<u32> {
        let body: String = self.conn.query_row("SELECT body FROM project WHERE id=1", [], |r| r.get(0))?;
        let v: serde_json::Value = serde_json::from_str(&body)?;
        v["schema_version"].as_u64().map(|x| x as u32).ok_or(StoreError::Missing("schema_version"))
    }

    /// SQLite's own consistency check; `Ok(())` when the file is sound.
    pub fn integrity_check(&self) -> Result<()> {
        let r: String = self.conn.query_row("PRAGMA integrity_check", [], |r| r.get(0))?;
        if r == "ok" { Ok(()) } else { Err(StoreError::NotAProject(format!("integrity check failed: {r}"))) }
    }

    /// Number of stored blobs and changes (for backup reports).
    pub fn counts(&self) -> Result<(usize, usize)> {
        let b: i64 = self.conn.query_row("SELECT COUNT(*) FROM blobs", [], |r| r.get(0))?;
        let c: i64 = self.conn.query_row("SELECT COUNT(*) FROM changes", [], |r| r.get(0))?;
        Ok((b as usize, c as usize))
    }

    pub fn history(&self, limit: usize) -> Result<Vec<Change>> {
        let mut st = self.conn.prepare("SELECT seq, op, at_unix FROM changes ORDER BY seq DESC LIMIT ?1")?;
        let rows = st.query_map([limit as i64], |r| Ok(Change { seq: r.get(0)?, op: r.get(1)?, at_unix: r.get(2)? }))?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    /// Store a content-addressed blob; returns its SHA-256.
    pub fn put_blob(&mut self, kind: &str, media_type: &str, data: &[u8]) -> Result<String> {
        let tx = self.conn.transaction()?;
        let hash = Self::insert_blob(&tx, kind, media_type, data)?;
        tx.commit()?;
        Ok(hash)
    }

    fn insert_blob(tx: &Transaction<'_>, kind: &str, media_type: &str, data: &[u8]) -> Result<String> {
        let hash = sha256_hex(data);
        tx.execute("INSERT OR IGNORE INTO blobs(hash, kind, media_type, data, created_unix) VALUES(?1, ?2, ?3, ?4, ?5)", params![hash, kind, media_type, data, now()])?;
        // Identical content is stored once; the pointer records which blob of a kind was written last.
        tx.execute("INSERT INTO meta(key, value) VALUES(?1, ?2) ON CONFLICT(key) DO UPDATE SET value=excluded.value", params![format!("latest:{kind}"), hash])?;
        Ok(hash)
    }

    pub fn get_blob(&self, hash: &str) -> Result<Option<Vec<u8>>> {
        Ok(self.conn.query_row("SELECT data FROM blobs WHERE hash=?1", [hash], |r| r.get(0)).optional()?)
    }

    /// Latest blob of a kind (e.g. "results").
    pub fn latest_blob(&self, kind: &str) -> Result<Option<(String, Vec<u8>)>> {
        let ptr: Option<String> = self.conn.query_row("SELECT value FROM meta WHERE key=?1", [format!("latest:{kind}")], |r| r.get(0)).optional()?;
        if let Some(h) = ptr { if let Some(d) = self.get_blob(&h)? { return Ok(Some((h, d))); } }
        Ok(self.conn.query_row("SELECT hash, data FROM blobs WHERE kind=?1 ORDER BY created_unix DESC, rowid DESC LIMIT 1", [kind], |r| Ok((r.get(0)?, r.get(1)?))).optional()?)
    }

    /// Checkpoint the WAL into the main file (call before copying/sharing).
    pub fn checkpoint(&self) -> Result<()> { self.conn.pragma_update(None, "wal_checkpoint", "TRUNCATE")?; Ok(()) }

    /// Write a compact, self-contained copy (portable export).
    pub fn export_copy(&self, dest: &Path) -> Result<()> {
        self.conn.execute("VACUUM INTO ?1", [dest.to_string_lossy()])?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn create_save_undo_blob_roundtrip() {
        let dir = std::env::temp_dir().join(format!("sc-store-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("t.solarcraft");
        let _ = std::fs::remove_file(&path);
        let mut p = Project::new("p", "Test", 4.711, -74.072);
        let mut s = Store::create(&path, &p).unwrap();
        assert!(Store::create(&path, &p).is_err());
        p.set_by_pointer("/arrays/0/tilt", serde_json::json!(12.0)).unwrap();
        s.save(&p, "set tilt").unwrap();
        drop(s);
        let mut s = Store::open(&path).unwrap();
        assert_eq!(s.load().unwrap().arrays[0].tilt.value, 12.0);
        let h = s.put_blob("weather", "application/json", b"{}").unwrap();
        assert_eq!(s.get_blob(&h).unwrap().unwrap(), b"{}");
        let restored = s.undo().unwrap().unwrap();
        assert_eq!(restored.arrays[0].tilt.value, 5.0);
        assert_eq!(s.load().unwrap().arrays[0].tilt.value, 5.0);
        let copy = dir.join("copy.solarcraft");
        let _ = std::fs::remove_file(&copy);
        s.export_copy(&copy).unwrap();
        assert_eq!(Store::open(&copy).unwrap().load().unwrap().arrays[0].tilt.value, 5.0);
        std::fs::remove_dir_all(&dir).ok();
    }

    fn snap(s: &Store) -> serde_json::Value { serde_json::to_value(s.load().unwrap()).unwrap() }

    /// Property test: for random edit sequences, undoing everything restores the original and
    /// redoing everything restores the final state; any new edit clears the redo chain.
    #[test]
    fn random_edits_undo_all_then_redo_all() {
        let dir = std::env::temp_dir().join(format!("sc-store-redo-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for seed in 1..=12u64 {
            let path = dir.join(format!("r{seed}.solarcraft"));
            let _ = std::fs::remove_file(&path);
            let mut p = Project::new("p", "Redo", 4.711, -74.072);
            let mut s = Store::create(&path, &p).unwrap();
            let original = snap(&s);
            let mut state = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
            let mut next = move || { state ^= state << 13; state ^= state >> 7; state ^= state << 17; state };
            let mut states = vec![original.clone()];
            let n = 5 + (next() % 20) as usize;
            for _ in 0..n {
                let r = next();
                let (ptr, val) = match r % 4 {
                    0 => ("/arrays/0/tilt", serde_json::json!((r >> 8) % 60)),
                    1 => ("/arrays/0/azimuth", serde_json::json!((r >> 8) % 360)),
                    2 => ("/site/albedo", serde_json::json!(((r >> 8) % 50) as f64 / 100.0)),
                    _ => ("/losses/soiling_pct", serde_json::json!(((r >> 8) % 10) as f64)),
                };
                p.set_by_pointer(ptr, val).unwrap();
                s.save(&p, &format!("set {ptr}")).unwrap();
                let now = snap(&s);
                if states.last() != Some(&now) { states.push(now); }
            }
            let last = states.last().unwrap().clone();
            assert_eq!(s.redo_depth().unwrap(), 0);
            assert!(s.redo().unwrap().is_none(), "nothing to redo before any undo");
            for _ in 1..states.len() { assert!(s.undo().unwrap().is_some()); }
            assert!(s.undo().unwrap().is_none());
            assert_eq!(snap(&s), original, "seed {seed}: undo all");
            assert_eq!(s.redo_depth().unwrap(), states.len() - 1);
            // Partial redo then a fresh edit clears the chain.
            if states.len() > 3 {
                s.redo().unwrap().unwrap();
                assert_eq!(snap(&s), states[1]);
                let mut q = s.load().unwrap();
                q.set_by_pointer("/site/albedo", serde_json::json!(0.777)).unwrap();
                s.save(&q, "diverge").unwrap();
                assert_eq!(s.redo_depth().unwrap(), 0);
                assert!(s.redo().unwrap().is_none());
                s.undo().unwrap();
                s.undo().unwrap();
                assert_eq!(snap(&s), original);
                // Rebuild the original chain for the final check.
                for st in &states[1..] {
                    let mut q: Project = serde_json::from_value(st.clone()).unwrap();
                    q.id = "p".into();
                    s.save(&q, "replay").unwrap();
                }
                for _ in 1..states.len() { s.undo().unwrap(); }
                assert_eq!(snap(&s), original);
            }
            let mut redone = 0;
            while s.redo().unwrap().is_some() { redone += 1; }
            assert_eq!(redone, states.len() - 1, "seed {seed}");
            assert_eq!(snap(&s), last, "seed {seed}: redo all");
            // Undo/redo survive reopening the file.
            drop(s);
            let mut s = Store::open(&path).unwrap();
            s.undo().unwrap();
            assert_eq!(s.redo_depth().unwrap(), 1);
            drop(s);
            let mut s = Store::open(&path).unwrap();
            assert_eq!(s.redo_depth().unwrap(), 1);
            s.redo().unwrap();
            assert_eq!(snap(&s), last);
        }
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn newer_project_schema_is_preserved_when_opening_or_undoing() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch("CREATE TABLE project(id INTEGER PRIMARY KEY, body TEXT NOT NULL, rev INTEGER NOT NULL);
            CREATE TABLE changes(seq INTEGER PRIMARY KEY, before TEXT);").unwrap();
        let current = Project::new("future", "Future", 4.711, -74.072);
        let mut future = serde_json::to_value(&current).unwrap();
        future["schema_version"] = serde_json::json!(solarcraft_model::SCHEMA_VERSION + 1);
        future["future_data"] = serde_json::json!({"keep": true});
        let body = future.to_string();
        conn.execute("INSERT INTO project VALUES(1, ?1, 2)", [&body]).unwrap();
        conn.execute("INSERT INTO changes VALUES(2, ?1)", [serde_json::to_string(&current).unwrap()]).unwrap();
        let mut store = Store { conn };
        assert!(matches!(store.load(), Err(StoreError::NotAProject(_))));
        assert!(matches!(store.undo(), Err(StoreError::NotAProject(_))));
        let saved: String = store.conn.query_row("SELECT body FROM project", [], |row| row.get(0)).unwrap();
        assert_eq!(saved, body);
    }

    #[test]
    fn unknown_fields_of_a_supported_schema_survive_save_and_undo() {
        let dir = std::env::temp_dir().join(format!("sc-extra-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("p.solarcraft");
        let mut store = Store::create(&path, &Project::new("x", "X", 47.0, 8.0)).unwrap();
        let mut raw = serde_json::to_value(store.load().unwrap()).unwrap();
        raw["future_section"] = serde_json::json!({"keep": [1, 2, {"deep": true}]});
        raw["note_from_other_tool"] = serde_json::json!("hello");
        store.conn.execute("UPDATE project SET body=?1 WHERE id=1", [raw.to_string()]).unwrap();
        let mut p = store.load().unwrap();
        assert_eq!(p.extra.len(), 2);
        p.name.value = "Renamed".into();
        store.save(&p, "rename").unwrap();
        let again = serde_json::to_value(store.load().unwrap()).unwrap();
        assert_eq!(again["future_section"], raw["future_section"]);
        assert_eq!(again["note_from_other_tool"], raw["note_from_other_tool"]);
        store.update("edit", |p| p.site.albedo.value = 0.3).unwrap();
        assert_eq!(serde_json::to_value(store.load().unwrap()).unwrap()["future_section"], raw["future_section"]);
        let prev = store.undo().unwrap().unwrap();
        assert_eq!(prev.extra.len(), 2);
        // Without unknown fields nothing extra is written.
        let plain = serde_json::to_value(Project::new("y", "Y", 1.0, 2.0)).unwrap();
        assert!(plain.get("extra").is_none());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn unknown_fields_inside_nested_objects_survive_saves_until_their_parent_goes() {
        let dir = std::env::temp_dir().join(format!("sc-nested-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("p.solarcraft");
        let mut start = Project::new("x", "X", 47.0, 8.0);
        let mut battery = solarcraft_model::equipment::BatterySpec::generic_lfp(10.0);
        battery.id = "bank-a".into();
        start.library.batteries.push(battery);
        let mut store = Store::create(&path, &start).unwrap();
        let mut raw = serde_json::to_value(store.load().unwrap()).unwrap();
        raw["site"]["future_site_flag"] = serde_json::json!({"level": 3});
        let batteries = raw["library"]["batteries"].as_array_mut().unwrap();
        let at = batteries.iter().position(|b| b["id"] == "bank-a").unwrap();
        batteries[at]["future_cell_data"] = serde_json::json!([1, 2, 3]);
        batteries[at]["capacity_kwh"] = serde_json::json!(10.0);
        store.conn.execute("UPDATE project SET body=?1 WHERE id=1", [raw.to_string()]).unwrap();
        let stored = || -> serde_json::Value {
            let body: String = Connection::open(&path).unwrap().query_row("SELECT body FROM project", [], |r| r.get(0)).unwrap();
            serde_json::from_str(&body).unwrap()
        };
        let battery = |v: &serde_json::Value| v["library"]["batteries"].as_array().unwrap().iter().find(|b| b["id"] == "bank-a").cloned().unwrap();
        // A save through the typed project keeps both nested unknown fields; known edits still apply.
        let mut p = store.load().unwrap();
        p.name.value = "Renamed".into();
        p.library.batteries.iter_mut().find(|b| b.id == "bank-a").unwrap().capacity_kwh = 12.0;
        p.library.batteries.insert(0, solarcraft_model::equipment::BatterySpec::generic_lfp(5.0));
        store.save(&p, "rename").unwrap();
        let v = stored();
        assert_eq!(v["site"]["future_site_flag"], serde_json::json!({"level": 3}));
        assert_eq!(battery(&v)["future_cell_data"], serde_json::json!([1, 2, 3]));
        assert_eq!(battery(&v)["capacity_kwh"], serde_json::json!(12.0));
        // Later saves keep them too, and undo restores the stored body verbatim.
        store.update("albedo", |p| p.site.albedo.value = 0.3).unwrap();
        assert_eq!(stored()["site"]["future_site_flag"], serde_json::json!({"level": 3}));
        store.undo().unwrap();
        assert_eq!(battery(&stored())["future_cell_data"], serde_json::json!([1, 2, 3]));
        // Removing the parent removes its unknown fields with it.
        store.update("drop battery", |p| p.library.batteries.retain(|b| b.id != "bank-a")).unwrap();
        assert!(!stored().to_string().contains("future_cell_data"));
        assert_eq!(stored()["site"]["future_site_flag"], serde_json::json!({"level": 3}));
        std::fs::remove_dir_all(&dir).ok();
    }
}
