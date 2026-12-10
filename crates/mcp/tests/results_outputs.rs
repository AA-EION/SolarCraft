// SPDX-License-Identifier: GPL-3.0-or-later
//! Results export, I–V curves, carpet-plot data, CO2 and report pictures over the real MCP binary.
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
    fn ok(&mut self, name: &str, args: Value) -> Value {
        let r = self.call(name, args);
        assert_eq!(r["result"]["isError"], json!(false), "{name}: {r}");
        r["result"]["structuredContent"].clone()
    }
}

#[test]
fn outputs_are_available_as_tools_and_stay_inside_the_workspace() {
    let ws = std::env::temp_dir().join(format!("sc-mcp-outputs-{}", std::process::id()));
    std::fs::create_dir_all(&ws).unwrap();
    let mut c = Client::start(&ws);
    c.request("initialize", json!({"protocolVersion": "2025-11-25", "capabilities": {}, "clientInfo": {"name": "test", "version": "1"}}));
    c.send(json!({"jsonrpc": "2.0", "method": "notifications/initialized"}));
    let tools = c.request("tools/list", json!({}));
    let names: Vec<&str> = tools["result"]["tools"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap()).collect();
    for n in ["export_results", "results_channels", "results_heatmap", "results_environment", "iv_curves", "report_picture_add", "report_picture_update", "report_picture_remove", "report_picture_list"] {
        assert!(names.contains(&n), "missing {n}");
    }
    c.ok("create_project", json!({"file": "o.solarcraft", "name": "Outputs", "latitude": 4.711, "longitude": -74.072, "target_kwp": 4}));
    c.ok("use_demo_weather", json!({"file": "o.solarcraft"}));
    c.ok("simulate", json!({"file": "o.solarcraft"}));

    let r = c.ok("export_results", json!({"file": "o.solarcraft", "output": "monthly.csv", "aggregation": "monthly", "channels": ["pv_ac", "poa_w_m2"], "decimal": ",", "decimals": 2}));
    assert_eq!(r["rows"], json!(12));
    let csv = std::fs::read_to_string(ws.join("monthly.csv")).unwrap();
    assert!(csv.starts_with("timestamp;pv_ac [kWh];poa_w_m2 [W/m²]\n2025-01;"), "{csv}");
    let again = c.call("export_results", json!({"file": "o.solarcraft", "output": "monthly.csv"}));
    assert!(again["error"].is_object() || again["result"]["isError"] == json!(true), "must not overwrite silently: {again}");
    let escape = c.call("export_results", json!({"file": "o.solarcraft", "output": "../out.csv"}));
    assert!(escape["error"].is_object() || escape["result"]["isError"] == json!(true), "{escape}");
    let inline = c.ok("export_results", json!({"file": "o.solarcraft", "aggregation": "annual", "channels": ["pv_ac"]}));
    assert!(inline["content"].as_str().unwrap().starts_with("timestamp,pv_ac [kWh]\n2025,"));

    let curves = c.ok("iv_curves", json!({"file": "o.solarcraft", "scope": "module", "g_w_m2": 800, "t_cell_c": 40}));
    let mpp = curves["curves"][0]["mpp"]["p"].as_f64().unwrap();
    assert!(mpp > 100.0 && curves["conditions"]["source"] == "given", "{curves}");
    assert_eq!(c.ok("results_heatmap", json!({"file": "o.solarcraft"}))["grid"].as_array().unwrap().len(), 365);
    assert!(c.ok("results_environment", json!({"file": "o.solarcraft"}))["avoided_kg_per_year"].as_f64().unwrap() > 500.0);

    let png = image_bytes();
    std::fs::write(ws.join("pic.png"), png).unwrap();
    let added = c.ok("report_picture_add", json!({"file": "o.solarcraft", "source": "pic.png", "caption": "Entrance"}));
    assert_eq!(added["pictures"][0]["caption"], "Entrance");
    let escape = c.call("report_picture_add", json!({"file": "o.solarcraft", "source": "../pic.png"}));
    assert!(escape["error"].is_object() || escape["result"]["isError"] == json!(true), "{escape}");
    assert_eq!(c.ok("report_picture_list", json!({"file": "o.solarcraft"}))["pictures"].as_array().unwrap().len(), 1);
    assert_eq!(c.ok("report_picture_update", json!({"file": "o.solarcraft", "id": "pic-1", "caption": "Front"}))["pictures"][0]["caption"], "Front");
    assert_eq!(c.ok("report_picture_remove", json!({"file": "o.solarcraft", "id": "pic-1"}))["pictures"].as_array().unwrap().len(), 0);
    std::fs::remove_dir_all(&ws).ok();
}

/// A 2×2 RGB PNG.
fn image_bytes() -> Vec<u8> {
    let mut out = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
    let chunk = |kind: &[u8; 4], data: &[u8], out: &mut Vec<u8>| {
        out.extend((data.len() as u32).to_be_bytes());
        out.extend(kind);
        out.extend(data);
        let mut crc = 0xFFFF_FFFFu32;
        for &byte in kind.iter().chain(data) {
            crc ^= u32::from(byte);
            for _ in 0..8 { crc = if crc & 1 == 1 { 0xEDB8_8320 ^ (crc >> 1) } else { crc >> 1 }; }
        }
        out.extend((!crc).to_be_bytes());
    };
    chunk(b"IHDR", &[0, 0, 0, 2, 0, 0, 0, 2, 8, 2, 0, 0, 0], &mut out);
    // Stored (uncompressed) deflate block: two scanlines of filter byte + 6 bytes.
    let raw: Vec<u8> = vec![0, 255, 0, 0, 0, 255, 0, 0, 0, 0, 255, 255, 255, 255];
    let mut z = vec![0x78, 0x01, 0x01, raw.len() as u8, 0, !(raw.len() as u8), 0xFF];
    z.extend(&raw);
    let (mut a, mut b) = (1u32, 0u32);
    for &byte in &raw { a = (a + u32::from(byte)) % 65521; b = (b + a) % 65521; }
    z.extend(((b << 16) | a).to_be_bytes());
    chunk(b"IDAT", &z, &mut out);
    chunk(b"IEND", &[], &mut out);
    out
}
