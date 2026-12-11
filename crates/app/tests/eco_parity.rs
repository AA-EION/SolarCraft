// SPDX-License-Identifier: GPL-3.0-or-later
//! Tariff calendar, capacity prices, follow-up investments, bankability and sensitivity through the JSON API.
use serde_json::{json, Value};
use solarcraft_app::api::invoke_json;

fn call(m: &str, p: Value) -> Value { serde_json::from_str(&invoke_json(&json!({"method": m, "params": p}).to_string(), &mut |_| true)).unwrap() }
fn ok(m: &str, p: Value) -> Value { let r = call(m, p); assert_eq!(r["ok"], json!(true), "{r}"); r["result"].clone() }

fn setup(name: &str) -> String {
    let dir = std::env::temp_dir().join(format!("sc-eco-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let f = dir.join(name);
    let _ = std::fs::remove_file(&f);
    let fs = f.to_str().unwrap().to_string();
    ok("create_project", json!({"file": fs, "name": "Eco", "latitude": 3.45, "longitude": -76.53, "target_kwp": 3}));
    ok("use_demo_weather", json!({"file": fs}));
    ok("set_roof", json!({"file": fs, "outline": [[0,0],[8,0],[8,5],[0,5]], "obstacles": []}));
    ok("set_section", json!({"file": fs, "section": "loads", "value": {"profile": {"kind": "synthetic", "profile": "residential"}, "annual_kwh": 4000, "critical_fraction": 0.3}}));
    fs
}

#[test]
fn default_project_cash_flow_is_frozen() {
    let fs = setup("frozen.solarcraft");
    ok("simulate", json!({"file": fs}));
    let f = ok("cash_flow", json!({"file": fs}));
    let bits = |v: &Value| v.as_f64().unwrap().to_bits();
    // Captured before the holiday, capacity-price, follow-up, bankability and sensitivity features existed;
    // re-captured when the CEC module fit adopted SAM's temperature-equation constant (NPV −0.004 %).
    assert_eq!(bits(&f["npv"]), 4664676056272518965);
    assert_eq!(bits(&f["irr_pct"]), 4625405933110321387);
    assert_eq!(bits(&f["payback_years"]), 4618212092395326554);
    assert_eq!(bits(&f["lcoe_per_kwh"]), 4589883621155402512);
    for key in ["bankability"] { assert!(f.get(key).is_none(), "{key}"); }
    let project = ok("get_project", json!({"file": fs}));
    for key in ["holidays", "capacity"] { assert!(project["tariff"].get(key).is_none(), "{key}"); }
    for key in ["follow_ups", "component_om"] { assert!(project["economics"].get(key).is_none(), "{key}"); }
}

#[test]
fn capacity_follow_ups_bankability_sensitivity_and_debt_sizing_flow_through_the_api() {
    let fs = setup("flow.solarcraft");
    ok("simulate", json!({"file": fs}));
    let base = ok("cash_flow", json!({"file": fs}));
    // Sensitivity on the stored result needs no new simulation and reproduces the base case at step zero.
    let s = ok("sensitivity", json!({"file": fs, "variables": ["electricity_price", "investment", "yield"], "steps": [-10, 10]}));
    assert_eq!(s["base"]["npv"], base["npv"]);
    let curves = s["curves"].as_array().unwrap();
    assert_eq!(curves.len(), 3);
    assert!(curves.windows(2).all(|w| w[0]["npv_swing"].as_f64() >= w[1]["npv_swing"].as_f64()));
    let price = curves.iter().find(|c| c["variable"] == "electricity_price").unwrap();
    assert!(price["points"][2]["npv"].as_f64() > price["points"][0]["npv"].as_f64());
    // The debt sizing helper replaces the loans and is deterministic.
    let params = json!({"file": fs, "target_dscr": 1.2, "rate_pct": 5, "years": 10});
    let a = ok("size_debt", params.clone());
    assert_eq!(a, ok("size_debt", params));
    assert!(a["amount"].as_f64().unwrap() > 0.0 || a["infeasible"] == true);
    // Capacity prices, follow-ups and a loan change the bills and the results; the sensitivity then needs a new run.
    let project = ok("get_project", json!({"file": fs}));
    let (mut tariff, mut economics) = (project["tariff"].clone(), project["economics"].clone());
    tariff["capacity"] = json!({"annual_peak_per_kw": 5, "contracted_kw": 2, "contracted_price_per_kw_year": 10, "overrun_penalty_per_kw": 3, "ratchet": {"pct": 80, "months": 3}});
    tariff["holidays"] = json!({"dates": [{"month": 1, "day": 1}], "regions": ["de", "co"], "treat_as": "sunday"});
    economics["follow_ups"] = json!([{"name": "inverter swap", "year": 5, "amount": 400, "escalation_pct": 2, "life_years": 10}]);
    economics["component_om"] = json!({"per_kwp": 8, "fixed": 20, "escalation_pct": 3});
    economics["loans"] = json!([{"name": "bank", "investment_share_pct": 50, "rate_pct": 4, "years": 10}]);
    ok("set_section", json!({"file": fs, "section": "tariff", "value": tariff.clone()}));
    ok("set_section", json!({"file": fs, "section": "economics", "value": economics}));
    assert_eq!(call("sensitivity", json!({"file": fs}))["error"]["code"], "NO_RESULTS");
    ok("simulate", json!({"file": fs}));
    let f = ok("cash_flow", json!({"file": fs}));
    assert!(f["bill_without"]["capacity"].as_f64().unwrap() > 0.0);
    assert!(f["years"][5]["follow_up"].as_f64().unwrap() > 400.0);
    let b = &f["bankability"];
    assert!(b["min_dscr"].as_f64().unwrap() <= b["avg_dscr"].as_f64().unwrap() && b["dscr"].as_array().unwrap().len() == 10);
    let s = ok("sensitivity", json!({"file": fs}));
    assert_eq!(s["curves"].as_array().unwrap().len(), 8);
    let validation = ok("validate", json!({"file": fs}));
    assert!(!validation["issues"].to_string().contains("TARIFF_CAPACITY"));
    // The Planner report carries the bankability and sensitivity sections.
    let preview = ok("report_preview", json!({"file": fs, "report_type": "system_planner"}));
    let ids: Vec<_> = preview["contents"].as_array().unwrap().iter().map(|c| c["id"].as_str().unwrap_or("").to_string()).collect();
    assert!(ids.contains(&"bankability".to_string()) && ids.contains(&"sensitivity".to_string()), "{ids:?}");
    tariff["holidays"] = json!({"dates": [{"month": 2, "day": 29}]});
    let _ = call("set_section", json!({"file": fs, "section": "tariff", "value": tariff}));
    let issues = ok("validate", json!({"file": fs}));
    assert!(issues["issues"].to_string().contains("TARIFF_HOLIDAYS"));
}
