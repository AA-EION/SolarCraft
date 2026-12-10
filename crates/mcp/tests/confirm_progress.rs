// SPDX-License-Identifier: GPL-3.0-or-later
//! MCP-002 (progress and cancellation of long runs) and MCP-003 (confirmation of destructive tools),
//! driven over stdio against the real binary.
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Write};
use std::process::{Command, Stdio};

struct Client { child: std::process::Child, out: std::sync::mpsc::Receiver<String>, id: u64, notes: Vec<Value> }
impl Client {
    fn start(ws: &std::path::Path) -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_solarcraft-mcp")).args(["--workspace", ws.to_str().unwrap()])
            .stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().unwrap();
        let stdout = BufReader::new(child.stdout.take().unwrap());
        let (tx, out) = std::sync::mpsc::channel();
        std::thread::spawn(move || { for line in stdout.lines() { let Ok(l) = line else { break }; if tx.send(l).is_err() { break; } } });
        let mut c = Client { child, out, id: 0, notes: vec![] };
        c.request("initialize", json!({"protocolVersion": "2025-11-25", "capabilities": {}, "clientInfo": {"name": "test", "version": "1"}}));
        c.send(json!({"jsonrpc": "2.0", "method": "notifications/initialized"}));
        c
    }
    fn send(&mut self, v: Value) { let s = self.child.stdin.as_mut().unwrap(); writeln!(s, "{v}").unwrap(); s.flush().unwrap(); }
    fn read(&mut self) -> Value { self.try_read(60).expect("no message from the server within 60 s") }
    fn try_read(&mut self, secs: u64) -> Option<Value> {
        let line = self.out.recv_timeout(std::time::Duration::from_secs(secs)).ok()?;
        Some(serde_json::from_str(&line).unwrap())
    }
    /// Send a request; notifications that arrive before the answer are kept in `notes`. `on_note` runs for each.
    fn request_with(&mut self, method: &str, params: Value, mut on_note: impl FnMut(&mut Self, &Value)) -> Value {
        self.id += 1;
        let id = self.id;
        self.send(json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}));
        loop {
            let v = self.read();
            if v["id"] == json!(id) && v.get("method").is_none() { return v; }
            if v.get("method").is_some() && v.get("id").is_none() { self.notes.push(v.clone()); on_note(self, &v); }
        }
    }
    fn request(&mut self, method: &str, params: Value) -> Value { self.request_with(method, params, |_, _| {}) }
    fn call(&mut self, name: &str, args: Value) -> Value { self.request("tools/call", json!({"name": name, "arguments": args})) }
}
impl Drop for Client { fn drop(&mut self) { let _ = self.child.kill(); } }

fn workspace(tag: &str) -> std::path::PathBuf {
    let ws = std::env::temp_dir().join(format!("sc-mcp-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&ws);
    std::fs::create_dir_all(&ws).unwrap();
    ws
}

fn project_with_weather(c: &mut Client, file: &str) {
    let r = c.call("create_project", json!({"file": file, "name": "Long run", "latitude": 47.0, "longitude": 8.0, "target_kwp": 6}));
    assert_eq!(r["result"]["isError"], json!(false), "{r}");
    let r = c.call("use_demo_weather", json!({"file": file}));
    assert_eq!(r["result"]["isError"], json!(false), "{r}");
}

#[test]
fn simulate_reports_progress_and_can_be_cancelled() {
    let ws = workspace("progress");
    let mut c = Client::start(&ws);
    project_with_weather(&mut c, "a.solarcraft");

    // With a progress token, notifications arrive before the answer, increasing, ending at 100.
    c.notes.clear();
    let r = c.request("tools/call", json!({"name": "simulate", "arguments": {"file": "a.solarcraft"}, "_meta": {"progressToken": "run-1"}}));
    assert_eq!(r["result"]["isError"], json!(false), "{r}");
    let baseline = r["result"]["structuredContent"]["annual"]["ac_kwh"].as_f64().unwrap();
    let progress: Vec<f64> = c.notes.iter().filter(|n| n["method"] == "notifications/progress" && n["params"]["progressToken"] == "run-1")
        .map(|n| n["params"]["progress"].as_f64().unwrap()).collect();
    assert!(progress.len() >= 3, "{progress:?}");
    assert!(progress.windows(2).all(|w| w[1] > w[0]) && *progress.last().unwrap() == 100.0, "{progress:?}");
    assert!(c.notes.iter().all(|n| n["params"]["total"] == json!(100.0) || n["method"] != "notifications/progress"));

    // Without a token nothing is sent and the result is the same.
    c.notes.clear();
    let r = c.call("simulate", json!({"file": "a.solarcraft"}));
    assert!(c.notes.iter().all(|n| n["method"] != "notifications/progress"));
    assert_eq!(r["result"]["structuredContent"]["annual"]["ac_kwh"].as_f64().unwrap(), baseline, "progress changes no result");

    // Cancellation after the first progress notification stops the run; the error is CANCELLED and nothing is stored.
    project_with_weather(&mut c, "b.solarcraft");
    let mut cancelled = false;
    let mut request_id = 0;
    c.id += 1;
    request_id = request_id.max(c.id);
    let id = c.id;
    c.send(json!({"jsonrpc": "2.0", "id": id, "method": "tools/call", "params": {"name": "simulate", "arguments": {"file": "b.solarcraft"}, "_meta": {"progressToken": "run-2"}}}));
    let answer = loop {
        let Some(v) = c.try_read(if cancelled { 20 } else { 60 }) else { break None };
        if v["id"] == json!(id) { break Some(v); }
        if v["method"] == "notifications/progress" && !cancelled {
            cancelled = true;
            c.send(json!({"jsonrpc": "2.0", "method": "notifications/cancelled", "params": {"requestId": request_id, "reason": "test"}}));
        }
    };
    assert!(cancelled, "a progress notification arrived before the answer");
    // A cancelled request may get no answer at all (the protocol allows that); when one arrives it must be the engine's CANCELLED error.
    if let Some(answer) = answer {
        assert_eq!(answer["result"]["isError"], json!(true), "{answer}");
        assert_eq!(answer["result"]["structuredContent"]["code"], json!("CANCELLED"), "{answer}");
    }
    let results = c.call("get_results", json!({"file": "b.solarcraft"}));
    assert_eq!(results["result"]["isError"], json!(true), "a cancelled run stores nothing: {results}");
}

#[test]
fn destructive_tools_need_a_confirmation_round() {
    let ws = workspace("confirm");
    let mut c = Client::start(&ws);
    let r = c.request("tools/list", json!({}));
    let tools = r["result"]["tools"].as_array().unwrap();
    for name in ["delete_project", "restore_backup", "library_import_data", "delete_template", "recovery_discard"] {
        let t = tools.iter().find(|t| t["name"] == name).unwrap_or_else(|| panic!("missing tool {name}"));
        assert!(t["inputSchema"]["properties"]["confirm_token"].is_object(), "{name} advertises confirm_token");
    }
    assert!(tools.iter().find(|t| t["name"] == "simulate").unwrap()["inputSchema"]["properties"]["confirm_token"].is_null());

    let r = c.call("create_project", json!({"file": "x.solarcraft", "name": "Doomed", "latitude": 4.0, "longitude": -74.0, "target_kwp": 4}));
    assert_eq!(r["result"]["isError"], json!(false), "{r}");

    // First call: refused with a preview and a token; the file is untouched.
    let r = c.call("delete_project", json!({"file": "x.solarcraft"}));
    assert_eq!(r["result"]["isError"], json!(true));
    let body = &r["result"]["structuredContent"];
    assert_eq!(body["code"], json!("CONFIRMATION_REQUIRED"), "{r}");
    assert_eq!(body["preview"]["project"]["name"], json!("Doomed"));
    assert!(body["expires_in_s"].as_u64().unwrap() > 0);
    let token = body["confirm_token"].as_str().unwrap().to_string();
    assert!(ws.join("x.solarcraft").exists());

    // A token for different arguments is refused (and does not delete anything).
    let r = c.call("delete_project", json!({"file": "x.solarcraft", "confirm_token": "cf-not-issued"}));
    assert_eq!(r["result"]["structuredContent"]["code"], json!("CONFIRMATION_INVALID"));
    assert!(ws.join("x.solarcraft").exists());
    let r = c.call("create_project", json!({"file": "y.solarcraft", "name": "Other", "latitude": 4.0, "longitude": -74.0, "target_kwp": 4}));
    assert_eq!(r["result"]["isError"], json!(false));
    let r = c.call("delete_project", json!({"file": "y.solarcraft", "confirm_token": token}));
    assert_eq!(r["result"]["structuredContent"]["code"], json!("CONFIRMATION_INVALID"), "a token is bound to its call: {r}");
    assert!(ws.join("y.solarcraft").exists());

    // The matching token performs it, once.
    let r = c.call("delete_project", json!({"file": "x.solarcraft", "confirm_token": token}));
    assert_eq!(r["result"]["isError"], json!(false), "{r}");
    assert_eq!(r["result"]["structuredContent"]["deleted"], json!("x.solarcraft"));
    assert!(!ws.join("x.solarcraft").exists() && ws.join("y.solarcraft").exists());
    let r = c.call("delete_project", json!({"file": "x.solarcraft", "confirm_token": token}));
    assert!(r["error"].is_object() || r["result"]["isError"] == json!(true), "the file is gone: {r}");

    // Restoring over an existing project needs confirmation only when it overwrites.
    let backup = c.call("export", json!({"file": "y.solarcraft", "output": "y-backup.solarcraft"}));
    let _ = backup;
    std::fs::copy(ws.join("y.solarcraft"), ws.join("y-backup.solarcraft")).unwrap();
    let r = c.call("restore_backup", json!({"source": "y-backup.solarcraft", "file": "fresh.solarcraft"}));
    assert_eq!(r["result"]["isError"], json!(false), "a new destination needs no confirmation: {r}");
    let r = c.call("restore_backup", json!({"source": "y-backup.solarcraft", "file": "fresh.solarcraft", "overwrite": true}));
    assert_eq!(r["result"]["structuredContent"]["code"], json!("CONFIRMATION_REQUIRED"), "{r}");
    assert_eq!(r["result"]["structuredContent"]["preview"]["replaced_project"]["name"], json!("Other"));
    let token = r["result"]["structuredContent"]["confirm_token"].as_str().unwrap().to_string();
    let r = c.call("restore_backup", json!({"source": "y-backup.solarcraft", "file": "fresh.solarcraft", "overwrite": true, "confirm_token": token}));
    assert_eq!(r["result"]["isError"], json!(false), "{r}");

    // A tool without destructive calls refuses a token outright.
    let r = c.call("validate", json!({"file": "y.solarcraft", "confirm_token": "cf-x"}));
    assert!(r["error"].is_object(), "{r}");
    // Recovery sessions: an unknown session previews as not found; the token is still required.
    let r = c.call("recovery_discard", json!({"session": "nope"}));
    assert_eq!(r["result"]["structuredContent"]["code"], json!("CONFIRMATION_REQUIRED"));
    assert_eq!(r["result"]["structuredContent"]["preview"]["found"], json!(false));
}
