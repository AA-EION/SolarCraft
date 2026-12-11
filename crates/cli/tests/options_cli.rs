// SPDX-License-Identifier: GPL-3.0-or-later
//! `solarcraft options get|set` over the options API (PRJ-018).
use std::process::Command;

fn run(config: &std::path::Path, args: &[&str]) -> (bool, String, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_solarcraft")).env("SOLARCRAFT_CONFIG", config).args(args).output().unwrap();
    (out.status.success(), String::from_utf8_lossy(&out.stdout).into(), String::from_utf8_lossy(&out.stderr).into())
}

#[test]
fn options_set_then_get_persists_and_validates() {
    let dir = std::env::temp_dir().join(format!("sc-cli-options-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let (ok, _, err) = run(&dir, &["options", "set", "language=de", "autosave_interval_s=120", "currency=USD"]);
    assert!(ok, "{err}");
    let (ok, out, _) = run(&dir, &["--json", "options", "get"]);
    assert!(ok);
    let v: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(v["settings"]["language"], "de");
    assert_eq!(v["settings"]["autosave_interval_s"], 120);
    let (ok, out, _) = run(&dir, &["--json", "options", "get", "currency"]);
    assert!(ok && out.trim() == "\"USD\"", "{out}");
    // Clearing a key, refusing an unknown key and a bad value.
    assert!(run(&dir, &["options", "set", "currency=null"]).0);
    assert!(!run(&dir, &["options", "set", "colour=blue"]).0);
    assert!(!run(&dir, &["options", "set", "language=xx"]).0);
    assert!(!run(&dir, &["options", "get", "nope"]).0);
    std::fs::remove_dir_all(&dir).ok();
}
