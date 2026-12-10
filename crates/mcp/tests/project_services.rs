// SPDX-License-Identifier: GPL-3.0-or-later
//! Project services over MCP: redo, equipment files, templates, examples and backup restore.
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Write};
use std::process::{Command, Stdio};

struct Client { child: std::process::Child, out: BufReader<std::process::ChildStdout>, id: u64 }
impl Client {
    fn start(ws: &std::path::Path) -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_solarcraft-mcp")).args(["--workspace", ws.to_str().unwrap()])
            .stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().unwrap();
        let out = BufReader::new(child.stdout.take().unwrap());
        Client { child, out, id: 0 }
    }
    fn send(&mut self, v: Value) { let s = self.child.stdin.as_mut().unwrap(); writeln!(s, "{v}").unwrap(); s.flush().unwrap(); }
    fn request(&mut self, method: &str, params: Value) -> Value {
        self.id += 1;
        let id = self.id;
        self.send(json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}));
        loop {
            let mut line = String::new();
            assert!(self.out.read_line(&mut line).unwrap() > 0, "server closed");
            let v: Value = serde_json::from_str(&line).unwrap();
            if v["id"] == json!(id) { return v; }
        }
    }
    fn call(&mut self, name: &str, args: Value) -> Value { self.request("tools/call", json!({"name": name, "arguments": args})) }
}

#[test]
fn redo_equipment_templates_examples_and_restore() {
    let ws = std::env::temp_dir().join(format!("sc-mcp-svc-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&ws);
    std::fs::create_dir_all(&ws).unwrap();
    let mut c = Client::start(&ws);
    c.request("initialize", json!({"protocolVersion": "2025-11-25", "capabilities": {}, "clientInfo": {"name": "test", "version": "1"}}));
    c.send(json!({"jsonrpc": "2.0", "method": "notifications/initialized"}));
    let tools = c.request("tools/list", json!({}));
    let names: Vec<&str> = tools["result"]["tools"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap()).collect();
    for n in ["redo", "restore_backup", "import_equipment_file", "library_export", "library_import_data", "equipment_updates", "apply_equipment_update", "save_template", "list_templates", "create_from_template", "example_projects", "user_defaults", "set_user_defaults"] { assert!(names.contains(&n), "missing {n}"); }
    let sc = |r: &Value| r["result"]["structuredContent"].clone();
    c.call("create_project", json!({"file": "a.solarcraft", "name": "A", "latitude": 4.7, "longitude": -74.0}));
    c.call("set_fields", json!({"file": "a.solarcraft", "edits": [{"pointer": "/arrays/0/tilt", "value": 21}]}));
    assert_eq!(sc(&c.call("undo", json!({"file": "a.solarcraft"})))["redo_available"], 1);
    assert_eq!(sc(&c.call("redo", json!({"file": "a.solarcraft"})))["redone"], true);
    assert_eq!(sc(&c.call("get_project", json!({"file": "a.solarcraft"})))["arrays"][0]["tilt"]["value"], 21.0);
    // A synthetic PAN file in the workspace becomes library and project equipment.
    std::fs::write(ws.join("m.PAN"), "PVObject_=pvModule\n  Manufacturer=Test Maker\n  Model=T-1\n  Width=1.1\n  Height=1.7\n  NCelS=60\n  Voc=38\n  Isc=10\n  Vmp=31\n  Imp=9.4\n  muISC=4\n  muVocSpec=-100\n  muPmpReq=-0.37\nEnd of PVObject pvModule\n").unwrap();
    let r = c.call("import_equipment_file", json!({"source": "m.PAN", "file": "a.solarcraft", "to_library": true}));
    assert_eq!(r["result"]["isError"], json!(false), "{r}");
    assert_eq!(sc(&r)["items"][0]["record"]["id"], "pan-test-maker-t-1");
    let r = c.call("library_export", json!({"output": "lib.csv", "format": "csv", "kind": "module"}));
    assert_eq!(sc(&r)["records"], 1, "{r}");
    // Templates stay in the workspace.
    let r = c.call("save_template", json!({"file": "a.solarcraft", "name": "Std"}));
    assert_eq!(r["result"]["isError"], json!(false), "{r}");
    assert!(std::fs::read_dir(ws.join(".solarcraft-config/templates")).unwrap().count() == 1);
    let r = c.call("create_from_template", json!({"template": "std", "file": "b.solarcraft", "name": "B", "latitude": 1.0, "longitude": 2.0}));
    assert_eq!(r["result"]["isError"], json!(false), "{r}");
    // Backup and restore without overwriting.
    let r = c.call("get_project", json!({"file": "b.solarcraft"}));
    assert_eq!(sc(&r)["name"]["value"], "B");
    let r = c.call("example_projects", json!({"dir": "ex", "ids": ["ground-mounted-plant"]}));
    assert_eq!(r["result"]["isError"], json!(false), "{r}");
    let r = c.call("restore_backup", json!({"source": "ex/ground-mounted-plant.solarcraft", "file": "ex/ground-mounted-plant.solarcraft"}));
    assert_eq!(r["result"]["isError"], json!(true));
    let r = c.call("restore_backup", json!({"source": "ex/ground-mounted-plant.solarcraft", "file": "../x.solarcraft"}));
    assert!(r["error"].is_object());
    let _ = c.child.kill();
    std::fs::remove_dir_all(&ws).ok();
}
