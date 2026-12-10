// SPDX-License-Identifier: GPL-3.0-or-later
//! Taxes, loans, incentives, tariff phases and hourly prices through the JSON API.
use serde_json::{json, Value};
use solarcraft_app::api::invoke_json;

fn call(m: &str, p: Value) -> Value { serde_json::from_str(&invoke_json(&json!({"method": m, "params": p}).to_string(), &mut |_| true)).unwrap() }
fn ok(m: &str, p: Value) -> Value { let r = call(m, p); assert_eq!(r["ok"], json!(true), "{r}"); r["result"].clone() }

fn setup(dir: &std::path::Path, name: &str) -> String {
    let f = dir.join(name);
    let _ = std::fs::remove_file(&f);
    let fs = f.to_str().unwrap().to_string();
    ok("create_project", json!({"file": fs, "name": "Economics", "latitude": 3.45, "longitude": -76.53, "target_kwp": 3}));
    ok("use_demo_weather", json!({"file": fs}));
    ok("set_roof", json!({"file": fs, "outline": [[0,0],[8,0],[8,5],[0,5]], "obstacles": []}));
    ok("set_section", json!({"file": fs, "section": "loads", "value": {"profile": {"kind": "synthetic", "profile": "residential"}, "annual_kwh": 4000, "critical_fraction": 0.3}}));
    fs
}

fn csv(dir: &std::path::Path, name: &str, rows: impl Iterator<Item = String>) -> String {
    let path = dir.join(name);
    std::fs::write(&path, rows.collect::<Vec<_>>().join("\n")).unwrap();
    path.to_str().unwrap().to_string()
}

#[test]
fn economics_options_flow_through_the_api() {
    let dir = std::env::temp_dir().join(format!("sc-econ-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let fs = setup(&dir, "e.solarcraft");
    let base = ok("simulate", json!({"file": fs}));
    let base_cash = ok("cash_flow", json!({"file": fs}));
    assert!(base_cash["years"][1].get("tax").is_none() && base_cash.get("npv_pre_tax").is_none());

    // Taxes, a loan list, incentives and an export price change are plain JSON-pointer edits.
    ok("set_fields", json!({"file": fs, "edits": [
        {"pointer": "/economics/tax/enabled", "value": true}, {"pointer": "/economics/tax/vat_pct", "value": 19},
        {"pointer": "/economics/tax/income_tax_pct", "value": 30},
        {"pointer": "/economics/tax/depreciation", "value": {"method": "declining_balance", "rate_pct": 25, "years": 10}},
        {"pointer": "/economics/loans", "value": [{"name": "bank", "repayment": "equal_principal", "investment_share_pct": 50, "rate_pct": 4, "years": 10, "grace_years": 1}]},
        {"pointer": "/economics/incentives", "value": [{"kind": "investment_grant", "name": "grant", "amount": 500, "year": 0}, {"kind": "production_bonus", "name": "bonus", "price_per_kwh": 0.02, "from_year": 1, "to_year": 5}]},
        {"pointer": "/tariff/export_changes", "value": [{"after_year": 10, "price": 0.03}]},
    ]}));
    let taxed = ok("simulate", json!({"file": fs}));
    assert_eq!(taxed["annual"]["ac_kwh"], base["annual"]["ac_kwh"]);
    let f = ok("cash_flow", json!({"file": fs}));
    let y = &f["years"];
    assert!(y[0]["vat"].as_f64().unwrap() > 0.0 && y[0]["incentives"] == json!(500.0));
    assert!(y[2]["interest"].as_f64().unwrap() > 0.0 && y[2]["principal"].as_f64().unwrap() > 0.0);
    assert_eq!(y[1]["principal"].as_f64().unwrap_or(0.0), 0.0, "grace year");
    assert!(y[1]["depreciation"].as_f64().unwrap() > y[10]["depreciation"].as_f64().unwrap());
    assert!(y[1]["incentives"].as_f64().unwrap() > 0.0 && y[6].get("incentives").is_none());
    assert!(f["npv_pre_tax"].is_number());
    assert!((f["npv"].as_f64().unwrap() - f["npv_pre_tax"].as_f64().unwrap()).abs() > 1.0);
    let after_tax: f64 = y.as_array().unwrap().iter().map(|r| r["cash_flow"].as_f64().unwrap()).sum();
    let pre_tax: f64 = y.as_array().unwrap().iter().map(|r| r["pre_tax_cash_flow"].as_f64().unwrap()).sum();
    let taxes: f64 = y.as_array().unwrap().iter().map(|r| r["tax"].as_f64().unwrap_or(0.0)).sum();
    assert!((pre_tax - taxes - after_tax).abs() < 1e-6);

    // A tariff phase from year 11 with its own import price.
    ok("set_fields", json!({"file": fs, "edits": [{"pointer": "/tariff/phases", "value": [{"from_year": 11, "tariff": serde_json::to_value(&ok("get_project", json!({"file": fs}))["tariff"]).unwrap()}]}]}));
    ok("set_fields", json!({"file": fs, "edits": [{"pointer": "/tariff/phases/0/tariff/import_price", "value": 0.60}]}));
    ok("simulate", json!({"file": fs}));
    let phased = ok("cash_flow", json!({"file": fs}));
    assert_eq!(phased["phases"][0]["from_year"], 11);
    assert!(phased["years"][11]["savings"].as_f64().unwrap() > 1.5 * phased["years"][10]["savings"].as_f64().unwrap());

    // Hourly prices: a constant import price and an export price that is negative in the midday hours.
    ok("set_fields", json!({"file": fs, "edits": [{"pointer": "/tariff/phases", "value": []}, {"pointer": "/economics/tax/enabled", "value": false}]}));
    ok("simulate", json!({"file": fs}));
    let without_series = ok("cash_flow", json!({"file": fs}));
    let imports = csv(&dir, "imp.csv", (0..8760).map(|_| "0.50".to_string()));
    let exports = csv(&dir, "exp.csv", (0..35040).map(|q| { let hour = (q / 4) % 24; format!("{}", if (10..15).contains(&hour) { -0.10 } else { 0.05 }) }));
    let bad = call("import_prices", json!({"file": fs, "kind": "import", "source": csv(&dir, "short.csv", (0..100).map(|_| "1".to_string()))}));
    assert_eq!(bad["error"]["code"], "LOAD_PARSE".replace("LOAD", "PRICE"));
    let imp = ok("import_prices", json!({"file": fs, "kind": "import", "source": imports}));
    assert_eq!(imp["values"], 8760);
    let exp = ok("import_prices", json!({"file": fs, "kind": "export", "source": exports}));
    assert_eq!(exp["source_step_minutes"], 15);
    assert_eq!(exp["negative_hours"], 5 * 365);
    assert!(exp["min"].as_f64().unwrap() < 0.0);
    assert_eq!(call("cash_flow", json!({"file": fs}))["error"]["code"], "NO_RESULTS");
    ok("simulate", json!({"file": fs}));
    let spot = ok("cash_flow", json!({"file": fs}));
    let bill = &spot["bill_with"];
    assert!(bill["export_credit"].as_f64().unwrap() < without_series["bill_with"]["export_credit"].as_f64().unwrap());
    let energy_price = bill["energy"].as_f64().unwrap() / bill["import_kwh"].as_f64().unwrap();
    assert!((energy_price - 0.50).abs() < 1e-9, "{energy_price}");
    // Removing the series restores the tariff prices.
    ok("import_prices", json!({"file": fs, "kind": "import"}));
    ok("import_prices", json!({"file": fs, "kind": "export"}));
    assert!(ok("get_project", json!({"file": fs}))["tariff"].get("dynamic").is_none());
    std::fs::remove_dir_all(&dir).ok();
}
