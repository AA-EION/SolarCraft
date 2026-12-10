// SPDX-License-Identifier: GPL-3.0-or-later
//! Idempotency keys for mutating MCP tools (MCP-003).
//!
//! A client may add `idempotency_key` (1 to 200 printable ASCII characters) to the arguments of any
//! mutating tool. The first successful call stores its result under the key. Repeating the call with
//! the same key and the same arguments returns the stored result without running the tool again;
//! the same key with a different tool or different arguments is an error (`invalid_params`), so a
//! retried request can never silently do something else. Failed calls are not stored: retrying them
//! with the same key runs them again. A repeat that arrives while the first call is still running is
//! refused. The newest `CAPACITY` keys are kept (in memory and in `idempotency.json` in the
//! configuration folder, so a retry after a restart still replays).
use serde_json::Value;
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::PathBuf;

pub const CAPACITY: usize = 256;
/// Results larger than this stay in memory only.
const PERSIST_MAX_BYTES: usize = 256 * 1024;

#[derive(Debug, Clone)]
struct Entry { tool: String, fingerprint: String, result: Value }

#[derive(Debug, PartialEq)]
pub enum Begin {
    /// Run the tool, then call [`Store::finish`].
    Fresh,
    /// Return this stored result.
    Replay(Value),
    /// The key was used for a different tool or different arguments.
    Mismatch(String),
    /// The first call with this key has not finished.
    InFlight,
}

pub struct Store { entries: HashMap<String, Entry>, order: VecDeque<String>, in_flight: HashSet<String>, file: Option<PathBuf> }

/// Canonical text of a tool call: tool name plus arguments with object keys sorted.
pub fn fingerprint(tool: &str, args: &Value) -> String {
    fn canon(v: &Value) -> Value {
        match v {
            Value::Object(m) => { let mut keys: Vec<&String> = m.keys().collect(); keys.sort(); Value::Array(keys.into_iter().map(|k| Value::Array(vec![Value::String(k.clone()), canon(&m[k])])).collect()) }
            Value::Array(a) => Value::Array(a.iter().map(canon).collect()),
            other => other.clone(),
        }
    }
    solarcraft_store::sha256_hex(format!("{tool}\n{}", canon(args)).as_bytes())
}

pub fn validate_key(key: &str) -> Result<(), String> {
    if key.is_empty() || key.len() > 200 || !key.chars().all(|c| c.is_ascii_graphic() || c == ' ') { return Err("idempotency_key must be 1 to 200 printable ASCII characters".into()); }
    Ok(())
}

impl Store {
    pub fn new(file: Option<PathBuf>) -> Self {
        let mut s = Store { entries: HashMap::new(), order: VecDeque::new(), in_flight: HashSet::new(), file };
        if let Some(doc) = s.file.as_ref().and_then(|f| std::fs::read_to_string(f).ok()).and_then(|t| serde_json::from_str::<Value>(&t).ok()) {
            for e in doc["entries"].as_array().into_iter().flatten() {
                if let (Some(k), Some(t), Some(f)) = (e["key"].as_str(), e["tool"].as_str(), e["fingerprint"].as_str()) {
                    s.order.push_back(k.to_string());
                    s.entries.insert(k.to_string(), Entry { tool: t.into(), fingerprint: f.into(), result: e["result"].clone() });
                }
            }
        }
        s
    }

    pub fn begin(&mut self, key: &str, tool: &str, fingerprint: &str) -> Begin {
        if let Some(e) = self.entries.get(key) {
            return if e.tool == tool && e.fingerprint == fingerprint { Begin::Replay(e.result.clone()) }
            else { Begin::Mismatch(format!("idempotency_key '{key}' was already used for {} with different arguments", if e.tool == tool { "this tool".to_string() } else { format!("'{}'", e.tool) })) };
        }
        if !self.in_flight.insert(key.to_string()) { return Begin::InFlight; }
        Begin::Fresh
    }

    /// Record the outcome of a [`Begin::Fresh`] call; `None` means it failed and nothing is stored.
    pub fn finish(&mut self, key: &str, tool: &str, fingerprint: &str, result: Option<Value>) {
        self.in_flight.remove(key);
        let Some(result) = result else { return };
        self.entries.insert(key.to_string(), Entry { tool: tool.into(), fingerprint: fingerprint.into(), result });
        self.order.push_back(key.to_string());
        while self.order.len() > CAPACITY { if let Some(old) = self.order.pop_front() { self.entries.remove(&old); } }
        self.persist();
    }

    fn persist(&self) {
        let Some(f) = &self.file else { return };
        let entries: Vec<Value> = self.order.iter().filter_map(|k| self.entries.get(k).map(|e| (k, e)))
            .filter(|(_, e)| e.result.to_string().len() <= PERSIST_MAX_BYTES)
            .map(|(k, e)| serde_json::json!({"key": k, "tool": e.tool, "fingerprint": e.fingerprint, "result": e.result})).collect();
        if let Some(d) = f.parent() { let _ = std::fs::create_dir_all(d); }
        let tmp = f.with_extension("tmp");
        if std::fs::write(&tmp, serde_json::to_vec(&serde_json::json!({"entries": entries})).unwrap_or_default()).is_ok() { let _ = std::fs::rename(&tmp, f); }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn same_key_same_arguments_replays_and_different_arguments_are_refused() {
        let mut s = Store::new(None);
        let fp = fingerprint("set_mode", &json!({"file": "a", "mode": "easy"}));
        assert_eq!(s.begin("k1", "set_mode", &fp), Begin::Fresh);
        assert_eq!(s.begin("k1", "set_mode", &fp), Begin::InFlight);
        s.finish("k1", "set_mode", &fp, Some(json!({"ok": 1})));
        assert_eq!(s.begin("k1", "set_mode", &fp), Begin::Replay(json!({"ok": 1})));
        // Key order of the arguments does not matter.
        assert_eq!(fingerprint("set_mode", &json!({"mode": "easy", "file": "a"})), fp);
        let other = fingerprint("set_mode", &json!({"file": "a", "mode": "detailed"}));
        assert!(matches!(s.begin("k1", "set_mode", &other), Begin::Mismatch(_)));
        assert!(matches!(s.begin("k1", "undo", &fp), Begin::Mismatch(_)));
        // A failure stores nothing: the same key can try again.
        assert_eq!(s.begin("k2", "set_mode", &fp), Begin::Fresh);
        s.finish("k2", "set_mode", &fp, None);
        assert_eq!(s.begin("k2", "set_mode", &fp), Begin::Fresh);
        assert!(validate_key("").is_err() && validate_key("ok-key_1").is_ok() && validate_key(&"x".repeat(201)).is_err() && validate_key("tab\there").is_err());
    }

    #[test]
    fn stored_results_survive_a_restart_and_the_oldest_are_dropped() {
        let f = std::env::temp_dir().join(format!("sc-idem-{}.json", std::process::id()));
        let _ = std::fs::remove_file(&f);
        let mut s = Store::new(Some(f.clone()));
        for i in 0..(CAPACITY + 5) { let k = format!("key-{i}"); assert_eq!(s.begin(&k, "t", "fp"), Begin::Fresh); s.finish(&k, "t", "fp", Some(json!(i))); }
        assert_eq!(s.begin("key-0", "t", "fp"), Begin::Fresh, "evicted");
        let mut again = Store::new(Some(f.clone()));
        assert_eq!(again.begin(&format!("key-{}", CAPACITY + 4), "t", "fp"), Begin::Replay(json!(CAPACITY + 4)));
        std::fs::remove_file(&f).ok();
    }
}
