//! Report templates, units, presentation profile, configurable charts and display settings through the JSON API.
use serde_json::{json, Value};
use solarcraft_app::api::invoke_json;

fn call(m: &str, p: Value) -> Value {
    serde_json::from_str(&invoke_json(&json!({"method": m, "params": p}).to_string(), &mut |_| true)).unwrap()
}
fn ok(m: &str, p: Value) -> Value { let r = call(m, p); assert_eq!(r["ok"], json!(true), "{m}: {r}"); r["result"].clone() }

#[test]
fn templates_units_presentation_and_charts() {
    let dir = std::env::temp_dir().join(format!("sc-repopt-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::env::set_var("SOLARCRAFT_CONFIG", dir.join("config"));
    let file = dir.join("p.solarcraft");
    let f = file.to_str().unwrap();
    ok("create_project", json!({"file": f, "name": "Options", "latitude": 3.4516, "longitude": -76.532, "target_kwp": 3}));
    ok("use_demo_weather", json!({"file": f}));
    let hash = |label: &str| { let r = ok("simulate", json!({"file": f})); r["manifest"]["inputs_hash"].clone().as_str().map(str::to_string).unwrap_or_else(|| panic!("{label}: {r}")) };
    let h0 = hash("first");

    // Existing profile, English, metric: unchanged by merely having settings available.
    let base = ok("report_preview", json!({"file": f, "report_type": "customer_extended", "lang": "en"}));
    let again = ok("report_preview", json!({"file": f, "report_type": "customer_extended", "lang": "en"}));
    assert_eq!(base["contents"], again["contents"]);
    assert!(base.get("brand").is_none());

    // Imperial units change printed lengths and temperatures only.
    let imperial = ok("report_preview", json!({"file": f, "report_type": "system_planner", "lang": "en", "units": "imperial"}));
    let metric = ok("report_preview", json!({"file": f, "report_type": "system_planner", "lang": "en"}));
    assert_ne!(imperial["contents"], metric["contents"]);
    assert!(imperial["contents"].to_string().contains("ft") || imperial["contents"].to_string().contains("°F"), "no imperial unit printed");
    assert_eq!(metric["contents"], ok("report_preview", json!({"file": f, "report_type": "system_planner", "lang": "en", "units": "metric"}))["contents"]);

    // UI settings.
    let s = ok("set_ui_settings", json!({"language": "fr", "unit_system": "imperial"}));
    assert_eq!(s["settings"]["language"], "fr");
    assert!(s["languages"].as_array().unwrap().len() >= 9);
    assert_eq!(call("set_ui_settings", json!({"language": "xx"}))["error"]["code"], "INVALID_ARGUMENT");
    // User unit setting now applies to projects that choose nothing.
    let from_user = ok("report_preview", json!({"file": f, "report_type": "system_planner", "lang": "en"}));
    assert_eq!(from_user["contents"], imperial["contents"]);
    ok("set_ui_settings", json!({"unit_system": "metric"}));

    // Templates: save, list, apply, branding in the view, default sections and names.
    let tpl = json!({"name": "Acme Solar", "company_name": "Acme Solar GmbH", "company_address": "Sonnenweg 1", "footer_text": "Acme confidential",
        "primary_color": "#aa2200", "accent_color": "#0033aa",
        "default_sections": {"customer_short": ["summary"]}, "section_names": {"summary": "Overview by Acme"}});
    ok("report_template_save", json!({"template": tpl, "default": false}));
    assert_eq!(call("report_template_save", json!({"template": {"name": "Bad", "primary_color": "red"}}))["error"]["code"], "INVALID_ARGUMENT");
    assert_eq!(ok("report_template_list", json!({}))["templates"][0]["name"], "Acme Solar");
    let branded = ok("report_preview", json!({"file": f, "report_type": "customer_short", "lang": "en", "template": "Acme Solar"}));
    assert_eq!(branded["brand"]["company_name"], "Acme Solar GmbH");
    assert!(branded["footer"].as_str().unwrap().starts_with("Acme confidential"));
    assert_eq!(call("report_preview", json!({"file": f, "template": "Nope"}))["error"]["code"], "NOT_FOUND");
    ok("report_template_apply", json!({"file": f, "name": "Acme Solar"}));
    let embedded = ok("report_preview", json!({"file": f, "report_type": "customer_extended", "lang": "en"}));
    assert_eq!(embedded["brand"]["primary"], "#aa2200");
    let h1 = hash("template");
    assert_eq!(h0, h1, "report settings must not change inputs_hash");

    // Presentation profile renders as PDF and DOCX, in a new language too.
    for (fmt, name) in [("pdf", "pres.pdf"), ("docx", "pres.docx")] {
        let out = dir.join(name);
        let r = ok("export_report", json!({"file": f, "output": out.to_str().unwrap(), "format": fmt, "report_type": "presentation", "lang": "it"}));
        assert!(r["bytes"].as_u64().unwrap() > 2000, "{r}");
    }
    let pres = ok("report_preview", json!({"file": f, "report_type": "presentation", "lang": "en", "template": null}));
    assert!(pres["contents"].as_array().unwrap().len() >= 5, "{pres}");

    // Configurable charts: render, save in the project, appear in the report; hash unchanged.
    let spec = json!({"id": "monthly-ac", "title": "AC energy by month", "channels": ["pv_ac"], "aggregation": "monthly", "type": "bar", "energy_unit": "kwh"});
    let svg = ok("chart", json!({"file": f, "spec": spec}));
    assert!(svg["svg"].as_str().unwrap().starts_with("<svg"));
    assert_eq!(svg["chart"]["points"], 12);
    let png_path = dir.join("c.png");
    ok("chart", json!({"file": f, "spec": spec, "format": "png", "output": png_path.to_str().unwrap()}));
    assert_eq!(&std::fs::read(&png_path).unwrap()[..4], b"\x89PNG");
    let area = json!({"id": "july", "channels": ["pv_ac", "inverter_ac_net"], "aggregation": "daily", "type": "area", "start_day": 182, "end_day": 212});
    assert_eq!(ok("chart", json!({"file": f, "spec": area}))["chart"]["points"], 31);
    let mixed = json!({"id": "m", "channels": ["pv_ac", "temp_air_c"], "aggregation": "monthly", "type": "line"});
    assert_eq!(call("chart", json!({"file": f, "spec": mixed}))["error"]["code"], "INVALID_ARGUMENT");
    assert_eq!(call("chart", json!({"file": f, "spec": {"id": "x", "channels": ["pv_ac"], "aggregation": "hourly", "type": "bar"}}))["error"]["code"], "INVALID_ARGUMENT");
    ok("chart_save", json!({"file": f, "spec": spec}));
    assert_eq!(ok("chart_list", json!({"file": f}))["charts"][0]["status"]["ok"], true);
    let with_chart = ok("report_preview", json!({"file": f, "report_type": "customer_extended", "lang": "en"}));
    assert!(with_chart["contents"].to_string().contains("AC energy by month"));
    assert_eq!(h0, hash("chart"));
    ok("chart_delete", json!({"file": f, "id": "monthly-ac"}));
    assert_eq!(call("chart_delete", json!({"file": f, "id": "monthly-ac"}))["error"]["code"], "NOT_FOUND");
    ok("report_template_apply", json!({"file": f, "name": null}));
    assert_eq!(ok("report_template_delete", json!({"name": "Acme Solar"}))["templates"].as_array().unwrap().len(), 0);
    let _ = std::fs::remove_dir_all(&dir);
}
