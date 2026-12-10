// SPDX-License-Identifier: GPL-3.0-or-later
//! `solarcraft export-results` end to end on a simulated project.
use std::process::Command;

fn run(args: &[&str]) -> (bool, String, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_solarcraft")).args(args).output().unwrap();
    (out.status.success(), String::from_utf8_lossy(&out.stdout).into(), String::from_utf8_lossy(&out.stderr).into())
}

#[test]
fn export_results_writes_csv_and_json_and_lists_channels() {
    let dir = std::env::temp_dir().join(format!("sc-cli-export-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("p.solarcraft");
    let f = file.to_str().unwrap();
    assert!(run(&["new", f, "--name", "Export", "--lat", "4.7", "--lon", "-74.1", "--kwp", "4"]).0);
    assert!(run(&["call", "use_demo_weather", &format!("{{\"file\":\"{f}\"}}")]).0);
    assert!(run(&["simulate", f]).0);

    let hourly = dir.join("hourly.csv");
    let (ok, stdout, stderr) = run(&["export-results", f, "-o", hourly.to_str().unwrap(), "--channels", "pv_ac,poa_w_m2", "--decimals", "4"]);
    assert!(ok, "{stderr}");
    assert!(stdout.contains("8760 rows, 2 columns"), "{stdout}");
    let csv = std::fs::read_to_string(&hourly).unwrap();
    assert!(csv.starts_with("timestamp,pv_ac [kWh],poa_w_m2 [W/m²]\n2025-01-01 00:00,"), "{}", &csv[..120.min(csv.len())]);
    let total: f64 = csv.lines().skip(1).map(|l| l.split(',').nth(1).unwrap().parse::<f64>().unwrap()).sum();
    assert!(total > 3000.0 && total < 9000.0, "{total}");

    let (ok, stdout, _) = run(&["export-results", f, "--aggregation", "monthly", "--channels", "pv_ac", "--decimal-comma"]);
    assert!(ok && stdout.starts_with("timestamp;pv_ac [kWh]\n2025-01;"), "{stdout}");
    let (ok, stdout, _) = run(&["export-results", f, "--format", "json", "--aggregation", "annual", "--channels", "pv_ac,poa_w_m2", "--wh"]);
    assert!(ok && stdout.contains("\"timestamps\"") && stdout.contains("\"unit\":\"Wh\""), "{stdout}");
    let (ok, stdout, _) = run(&["export-results", f, "--list"]);
    assert!(ok && stdout.contains("pv_ac") && stdout.contains("W/m²"), "{stdout}");
    let (ok, _, stderr) = run(&["export-results", f, "--aggregation", "monthly", "--decimal-comma", "--separator", "comma"]);
    assert!(!ok && stderr.contains("decimal comma"), "{stderr}");
    std::fs::remove_dir_all(&dir).ok();
}
