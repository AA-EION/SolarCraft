// SPDX-License-Identifier: GPL-3.0-or-later
//! Results export, environmental outputs, I–V curves, carpet plots and report pictures,
//! driven through the JSON API the shells, CLI and MCP server share.
use serde_json::{json, Value};
use solarcraft_app::api::invoke_json;
use std::path::{Path, PathBuf};

fn call(m: &str, p: Value) -> Value {
    serde_json::from_str(&invoke_json(&json!({"method": m, "params": p}).to_string(), &mut |_| true)).unwrap()
}
fn ok(m: &str, p: Value) -> Value {
    let r = call(m, p);
    assert_eq!(r["ok"], json!(true), "{m}: {r}");
    r["result"].clone()
}

struct Fixture { dir: PathBuf, file: String }
impl Drop for Fixture { fn drop(&mut self) { std::fs::remove_dir_all(&self.dir).ok(); } }

/// A grid-connected house with a battery and a simulated year.
fn fixture(name: &str) -> Fixture {
    let dir = std::env::temp_dir().join(format!("sc-outputs-{name}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("p.solarcraft").to_str().unwrap().to_string();
    ok("create_project", json!({"file": file, "name": "Outputs", "latitude": 4.711, "longitude": -74.072, "target_kwp": 5}));
    ok("use_demo_weather", json!({"file": file}));
    let ids = ok("add_generic_storage_equipment", json!({"file": file}))["ids"].clone();
    ok("set_section", json!({"file": file, "section": "loads", "value": {"profile": {"kind": "synthetic", "profile": "residential"}, "annual_kwh": 4200, "critical_fraction": 0.3}}));
    ok("set_section", json!({"file": file, "section": "storage", "value": {
        "battery_id": ids[1], "units": 1, "coupling": {"kind": "ac_coupled", "battery_inverter_id": ids[2]}, "model": "simple",
        "soc_min_pct": 10, "soc_max_pct": 95, "initial_soc_pct": 50, "backup_reserve_pct": 0, "grid_services_pct": 0,
        "charge_priority": ["backup", "self_consumption", "grid_services"], "grid_charge_backup": false, "grid_service": {"kind": "none"}, "outages": []}}));
    ok("simulate", json!({"file": file}));
    Fixture { dir, file }
}

fn column_sums(csv: &str, sep: char, comma: bool) -> Vec<(String, f64)> {
    let mut lines = csv.lines();
    let header: Vec<String> = lines.next().unwrap().split(sep).map(String::from).collect();
    let mut sums = vec![0.0; header.len()];
    for line in lines {
        for (i, cell) in line.split(sep).enumerate().skip(1) {
            let cell = if comma { cell.replace(',', ".") } else { cell.to_string() };
            sums[i] += cell.parse::<f64>().unwrap_or_else(|_| panic!("bad number '{cell}'"));
        }
    }
    header.into_iter().zip(sums).collect()
}

fn close(a: f64, b: f64) -> bool { (a - b).abs() <= 1e-6 * b.abs().max(1.0) }

#[test]
fn hourly_csv_sums_match_the_annual_results_at_every_resolution() {
    let fx = fixture("sums");
    let explain = ok("explain", json!({"file": fx.file}));
    let balance = &explain["balance"];
    let keys = ["pv_ac", "pv_dc", "load", "import", "export", "batt_charge", "batt_discharge", "curtailed"];
    let want = |key: &str| match key {
        "pv_ac" => balance["pv_ac_kwh"].as_f64().unwrap(), "pv_dc" => balance["pv_dc_kwh"].as_f64().unwrap(), "load" => balance["load_kwh"].as_f64().unwrap(),
        "import" => balance["import_kwh"].as_f64().unwrap(), "export" => balance["export_kwh"].as_f64().unwrap(),
        "batt_charge" => balance["batt_charge_kwh"].as_f64().unwrap(), "batt_discharge" => balance["batt_discharge_kwh"].as_f64().unwrap(),
        _ => balance["curtailed_kwh"].as_f64().unwrap() };
    for aggregation in ["hourly", "daily", "monthly", "annual"] {
        let out = fx.dir.join(format!("{aggregation}.csv"));
        let report = ok("export_results", json!({"file": fx.file, "output": out.to_str().unwrap(), "aggregation": aggregation, "channels": keys, "decimals": 9}));
        let rows = match aggregation { "hourly" => 8760, "daily" => 365, "monthly" => 12, _ => 1 };
        assert_eq!(report["rows"], json!(rows), "{aggregation}");
        let csv = std::fs::read_to_string(&out).unwrap();
        assert_eq!(csv.lines().count(), rows + 1);
        let sums = column_sums(&csv, ',', false);
        for key in keys {
            let (name, sum) = sums.iter().find(|(name, _)| name.starts_with(&format!("{key} "))).unwrap_or_else(|| panic!("{key} missing"));
            assert!(name.ends_with("[kWh]"), "{name}");
            assert!(close(*sum, want(key)), "{aggregation} {key}: csv {sum} vs balance {}", want(key));
            assert!(close(report["totals"][key].as_f64().unwrap(), want(key)));
        }
    }
    // Timestamps: first hour of the reference year, daily and monthly labels.
    let hourly = ok("export_results", json!({"file": fx.file, "aggregation": "hourly", "channels": ["pv_ac"]}))["content"].as_str().unwrap().to_string();
    let lines: Vec<&str> = hourly.lines().collect();
    assert_eq!(lines[0], "timestamp,pv_ac [kWh]");
    assert!(lines[1].starts_with("2025-01-01 00:00,") && lines[8760].starts_with("2025-12-31 23:00,"), "{} {}", lines[1], lines[8760]);
    let monthly = ok("export_results", json!({"file": fx.file, "aggregation": "monthly", "channels": ["pv_ac", "poa_w_m2"]}))["content"].as_str().unwrap().to_string();
    assert!(monthly.lines().nth(12).unwrap().starts_with("2025-12,"));
    // Irradiance aggregates as a mean, so it matches the run's mean plane irradiance, not a sum.
    let annual = ok("export_results", json!({"file": fx.file, "aggregation": "annual", "channels": ["poa_w_m2"], "header": "names"}))["content"].as_str().unwrap().to_string();
    let mean_poa: f64 = annual.lines().nth(1).unwrap().split(',').nth(1).unwrap().parse().unwrap();
    let poa_kwh = explain["annual"]["poa_kwh_m2"].as_f64().unwrap();
    assert!(close(mean_poa * 8.76, poa_kwh), "{mean_poa} W/m2 mean vs {poa_kwh} kWh/m2");
}

#[test]
fn csv_number_format_separator_units_and_json() {
    let fx = fixture("format");
    let semi = ok("export_results", json!({"file": fx.file, "aggregation": "monthly", "channels": ["pv_ac", "import"], "decimal": ",", "decimals": 3, "energy_unit": "wh"}));
    let content = semi["content"].as_str().unwrap();
    let mut lines = content.lines();
    assert_eq!(lines.next().unwrap(), "timestamp;pv_ac [Wh];import [Wh]");
    let first = lines.next().unwrap();
    assert!(first.starts_with("2025-01;") && first.matches(',').count() == 2 && !first.contains('.'), "{first}");
    let sums = column_sums(content, ';', true);
    assert!(sums[1].1 > 1e6, "Wh totals expected");
    // Tab separator, no header, comment header.
    let tab = ok("export_results", json!({"file": fx.file, "aggregation": "annual", "channels": "pv_ac,load", "separator": "tab", "header": "none", "comment_header": true}));
    let text = tab["content"].as_str().unwrap();
    assert!(text.starts_with("# SolarCraft results") && text.lines().last().unwrap().matches('\t').count() == 2);
    // JSON is locale independent and column oriented.
    let json_out = ok("export_results", json!({"file": fx.file, "format": "json", "aggregation": "daily", "channels": ["soc_pct", "export"], "decimal": ","}));
    let doc: Value = serde_json::from_str(json_out["content"].as_str().unwrap()).unwrap();
    assert_eq!(doc["timestamps"].as_array().unwrap().len(), 365);
    assert_eq!(doc["columns"][0]["aggregation"], "mean");
    assert!(doc["columns"][0]["values"][0].as_f64().is_some());
    // Rejections.
    for (params, fragment) in [
        (json!({"decimal": ",", "separator": ","}), "decimal comma"),
        (json!({"channels": ["nope"]}), "unknown channel"),
        (json!({"aggregation": "weekly"}), "aggregation"),
        (json!({"channels": ["ev_charging"]}), "not available"),
        (json!({"format": "xml"}), "format"),
    ] {
        let mut p = params.clone();
        p["file"] = json!(fx.file);
        let r = call("export_results", p);
        assert_eq!(r["error"]["code"], "INVALID_ARGUMENT", "{params}");
        assert!(r["error"]["message"].as_str().unwrap().contains(fragment), "{r}");
    }
    // The catalog lists channels with units; weather channels come from the stored weather.
    let channels = ok("results_channels", json!({"file": fx.file}));
    let list = channels["channels"].as_array().unwrap();
    assert!(list.iter().any(|c| c["key"] == "ghi_w_m2" && c["unit"] == "W/m²") && list.iter().any(|c| c["key"] == "soc_pct" && c["aggregation"] == "mean"));
    let banks = ok("results_summary", json!({"file": fx.file}))["battery_banks"].as_array().unwrap().len();
    assert_eq!(list.iter().filter(|c| c["key"].as_str().unwrap().starts_with("bank")).count(), banks * 4);
    if banks > 0 { assert!(list.iter().any(|c| c["key"] == "bank0_charge")); }
    let all = ok("export_results", json!({"file": fx.file, "aggregation": "annual", "channels": "all"}));
    assert_eq!(all["columns"].as_array().unwrap().len(), list.len());
}

#[test]
fn environmental_outputs_follow_the_documented_convention_and_do_not_invalidate_results() {
    let fx = fixture("env");
    let summary = ok("results_summary", json!({"file": fx.file}));
    let env = &summary["environment"];
    let balance = &summary["balance"];
    let counted = balance["pv_generation_kwh"].as_f64().unwrap() - balance["curtailed_kwh"].as_f64().unwrap();
    assert_eq!(env["grid_co2_g_per_kwh"], json!(480.0));
    assert!(close(env["pv_energy_kwh"].as_f64().unwrap(), counted));
    assert!(close(env["used_on_site_kwh"].as_f64().unwrap() + env["exported_kwh"].as_f64().unwrap(), counted));
    assert!(close(env["avoided_kg_per_year"].as_f64().unwrap(), counted * 0.48));
    // 20 years at 0.4 % degradation per year.
    let lifetime: f64 = (0..20).map(|y| 0.996f64.powi(y)).sum();
    assert!(close(env["avoided_kg_lifetime"].as_f64().unwrap(), counted * 0.48 * lifetime), "{env}");
    assert!(close(env["equivalents"]["car_km_per_year"].as_f64().unwrap(), counted * 0.48 * 1000.0 / 120.0));
    assert!(close(env["equivalents"]["trees_equivalent"].as_f64().unwrap(), counted * 0.48 / 21.0));

    let hash = summary["manifest"]["inputs_hash"].clone();
    ok("set_fields", json!({"file": fx.file, "edits": [{"pointer": "/report/grid_co2_g_per_kwh", "value": 200.0}, {"pointer": "/report/show_co2_equivalents", "value": false}]}));
    let again = ok("results_summary", json!({"file": fx.file}));
    assert_eq!(again["manifest"]["inputs_hash"], hash, "report settings must not change the results fingerprint");
    assert_eq!(again["annual"], summary["annual"]);
    assert!(close(again["environment"]["avoided_kg_per_year"].as_f64().unwrap(), counted * 0.2));
    assert!(again["environment"]["equivalents"].is_null());
    assert_eq!(ok("results_environment", json!({"file": fx.file}))["grid_co2_g_per_kwh"], json!(200.0));
    assert!(ok("explain", json!({"file": fx.file}))["environment"]["avoided_kg_lifetime"].as_f64().unwrap() > 0.0);
    // Variants do not carry the report settings away.
    ok("create_variant", json!({"file": fx.file, "name": "v"}));
    ok("apply_variant", json!({"file": fx.file, "id": "var-1"}));
    assert_eq!(ok("get_project", json!({"file": fx.file}))["report"]["grid_co2_g_per_kwh"], json!(200.0));
}

#[test]
fn every_report_profile_prints_the_environmental_section_in_four_languages() {
    let fx = fixture("env-report");
    ok("set_fields", json!({"file": fx.file, "edits": [{"pointer": "/report/grid_co2_g_per_kwh", "value": 350.0}]}));
    for (lang, title) in [("en", "Environmental benefit"), ("es", "Beneficio ambiental"), ("de", "Umweltnutzen"), ("pt-BR", "Benefício ambiental")] {
        for kind in ["customer_short", "customer_extended", "system_planner"] {
            let view = ok("report_preview", json!({"file": fx.file, "lang": lang, "report_type": kind}));
            let section = view["contents"].as_array().unwrap().iter().find(|s| s["id"] == "environment").unwrap_or_else(|| panic!("{lang} {kind}"));
            assert_eq!(section["title"], title);
            assert!(section.to_string().contains("350"), "{lang} {kind}: factor printed");
        }
    }
    let out = fx.dir.join("r.docx");
    ok("export_report", json!({"file": fx.file, "output": out.to_str().unwrap(), "format": "docx", "lang": "de", "report_type": "system_planner"}));
    assert!(std::fs::read(&out).unwrap().starts_with(b"PK"));
}

#[test]
fn iv_curves_pass_through_isc_voc_and_the_mpp_for_every_pv_model() {
    let fx = fixture("iv");
    let project = ok("get_project", json!({"file": fx.file}));
    let module = &project["library"]["modules"][0];
    let (isc, voc) = (module["i_sc"].as_f64().unwrap(), module["v_oc"].as_f64().unwrap());
    for model in ["single_diode", "two_diode", "two_diode_pvsol"] {
        ok("set_fields", json!({"file": fx.file, "edits": [{"pointer": "/simulation/pv_model", "value": model}]}));
        let r = ok("iv_curves", json!({"file": fx.file, "scope": "module", "g_w_m2": 1000, "t_cell_c": 25, "points": 200}));
        assert!(r["pv_model"].as_str().unwrap().starts_with(model), "{r}");
        let curve = &r["curves"][0];
        let points = curve["points"].as_array().unwrap();
        let (v0, i0) = (points[0][0].as_f64().unwrap(), points[0][1].as_f64().unwrap());
        assert_eq!(v0, 0.0);
        assert!((i0 - isc).abs() / isc < 0.02, "{model}: Isc {i0} vs datasheet {isc}");
        let last = points.last().unwrap();
        assert!((last[0].as_f64().unwrap() - curve["voc"].as_f64().unwrap()).abs() < 1e-9 && last[1].as_f64().unwrap() < 1e-3 * isc, "{model}: current at Voc");
        assert!((curve["voc"].as_f64().unwrap() - voc).abs() / voc < 0.02, "{model}: Voc {} vs {voc}", curve["voc"]);
        let pmax = points.iter().map(|p| p[2].as_f64().unwrap()).fold(0.0, f64::max);
        let mpp = curve["mpp"]["p"].as_f64().unwrap();
        assert!((pmax - mpp).abs() <= 1e-9 * mpp, "{model}: max of P {pmax} vs mpp {mpp}");
        // Monotone voltage axis, power consistent with V·I.
        assert!(points.windows(2).all(|w| w[0][0].as_f64().unwrap() <= w[1][0].as_f64().unwrap()));
        assert!(points.iter().all(|p| (p[2].as_f64().unwrap() - p[0].as_f64().unwrap() * p[1].as_f64().unwrap()).abs() < 1e-9));
        let datasheet_pmp = module["v_mp"].as_f64().unwrap() * module["i_mp"].as_f64().unwrap();
        assert!((mpp - datasheet_pmp).abs() / datasheet_pmp < 0.02, "{model}: {mpp} vs {datasheet_pmp}");
    }
}

#[test]
fn iv_curves_for_arrays_and_mppt_inputs_scale_with_the_string_layout_and_the_hour() {
    let fx = fixture("iv-config");
    let wiring = ok("stringing", json!({"file": fx.file}));
    let group = &wiring["inverters"][0]["unit"]["mppts"][0][0];
    let (series, strings) = (group["modules_per_string"].as_u64().unwrap(), group["strings"].as_u64().unwrap());
    let stc = ok("iv_curves", json!({"file": fx.file}));
    assert_eq!(stc["conditions"]["source"], "stc");
    let kinds: Vec<&str> = stc["curves"].as_array().unwrap().iter().map(|c| c["kind"].as_str().unwrap()).collect();
    assert_eq!(kinds[0], "module");
    assert!(kinds.contains(&"array") && kinds.contains(&"mppt"));
    let module = &stc["curves"][0];
    let array = stc["curves"].as_array().unwrap().iter().find(|c| c["kind"] == "array").unwrap();
    assert_eq!(array["modules_in_series"], json!(series));
    assert_eq!(array["parallel_strings"], json!(strings));
    let ratio = |a: &Value, b: &Value, key: &str| a[key].as_f64().unwrap() / b[key].as_f64().unwrap();
    assert!((ratio(array, module, "voc") - series as f64).abs() < 1e-9);
    assert!((ratio(array, module, "isc") - strings as f64).abs() < 1e-9);
    assert!((array["mpp"]["p"].as_f64().unwrap() / module["mpp"]["p"].as_f64().unwrap() - (series * strings) as f64).abs() < 1e-6);
    let mppt = stc["curves"].as_array().unwrap().iter().find(|c| c["kind"] == "mppt").unwrap();
    assert!((mppt["mpp"]["p"].as_f64().unwrap() - array["mpp"]["p"].as_f64().unwrap()).abs() / array["mpp"]["p"].as_f64().unwrap() < 1e-5, "numeric MPP of the tracker input");
    assert!(mppt["window"]["v_max"].as_f64().unwrap() > 0.0 && mppt["unit_id"].is_string());

    // At noon on a summer day the run's irradiance and module temperature drive the curve.
    let noon = ok("iv_curves", json!({"file": fx.file, "scope": "module", "day_of_year": 172, "hour_of_day": 12}));
    assert_eq!(noon["conditions"]["source"], "hour");
    let g = noon["conditions"]["g_w_m2"].as_f64().unwrap();
    let t = noon["conditions"]["t_cell_c"].as_f64().unwrap();
    assert!(g > 200.0 && g < 1300.0 && t > 5.0, "{noon}");
    let hour = ok("results_hours", json!({"file": fx.file, "day_of_year": 172}))["hours"][12].clone();
    assert!((hour["poa_w_m2"].as_f64().unwrap() - g).abs() / g < 0.25, "effective irradiance stays near the plane irradiance");
    assert!((hour["t_cell_c"].as_f64().unwrap() - t).abs() < 1e-3);
    assert!(noon["curves"][0]["mpp"]["p"].as_f64().unwrap() < module["mpp"]["p"].as_f64().unwrap() * 1.3);
    // Night: no light, no curve.
    let night = ok("iv_curves", json!({"file": fx.file, "scope": "module", "day_of_year": 172, "hour_of_day": 0}));
    assert_eq!(night["curves"][0]["mpp"]["p"], json!(0.0));
    assert_eq!(call("iv_curves", json!({"file": fx.file, "points": 3}))["error"]["code"], "INVALID_ARGUMENT");
    assert_eq!(call("iv_curves", json!({"file": fx.file, "hour": 99999}))["error"]["code"], "INVALID_ARGUMENT");
}

#[test]
fn heatmap_matrix_holds_every_hour_once() {
    let fx = fixture("heat");
    let map = ok("results_heatmap", json!({"file": fx.file, "channel": "pv_ac"}));
    let grid = map["grid"].as_array().unwrap();
    assert_eq!((grid.len(), grid[0].as_array().unwrap().len()), (365, 24));
    let total: f64 = grid.iter().flat_map(|d| d.as_array().unwrap()).map(|v| v.as_f64().unwrap()).sum();
    let annual = ok("explain", json!({"file": fx.file}))["balance"]["pv_ac_kwh"].as_f64().unwrap();
    assert!((total - annual).abs() / annual < 1e-4, "{total} vs {annual}");
    assert_eq!(map["unit"], "kWh");
    // The sun is up at noon and down at midnight on 21 June.
    assert!(grid[171][12].as_f64().unwrap() > 0.5 && grid[171][0].as_f64().unwrap() == 0.0);
    assert_eq!(call("results_heatmap", json!({"file": fx.file, "channel": "nope"}))["error"]["code"], "INVALID_ARGUMENT");
    // The same matrix agrees with the hourly CSV.
    let hourly = ok("export_results", json!({"file": fx.file, "channels": ["pv_ac"], "decimals": 6}))["content"].as_str().unwrap().to_string();
    let noon: f64 = hourly.lines().nth(1 + 171 * 24 + 12).unwrap().split(',').nth(1).unwrap().parse().unwrap();
    assert!((noon - grid[171][12].as_f64().unwrap()).abs() < 1e-5);
}

#[test]
fn extended_reports_draw_carpet_plots_and_the_daily_balance() {
    let fx = fixture("carpet");
    ok("set_fields", json!({"file": fx.file, "edits": [{"pointer": "/report/heatmap_channels", "value": ["pv_ac", "load", "soc_pct"]}]}));
    let ids = |kind: &str| -> Vec<String> {
        ok("report_preview", json!({"file": fx.file, "report_type": kind}))["contents"].as_array().unwrap().iter().map(|s| s["id"].as_str().unwrap().to_string()).collect()
    };
    assert!(!ids("customer_short").iter().any(|id| id == "carpet_plots" || id == "daily_balance"));
    for kind in ["customer_extended", "system_planner"] {
        let ids = ids(kind);
        assert!(ids.iter().any(|id| id == "carpet_plots") && ids.iter().any(|id| id == "daily_balance"), "{kind}");
    }
    let view = ok("report_preview", json!({"file": fx.file, "report_type": "customer_extended", "lang": "es", "include_figures": true}));
    let carpet = view["contents"].as_array().unwrap().iter().find(|s| s["id"] == "carpet_plots").unwrap();
    let figures: Vec<&Value> = carpet["blocks"].as_array().unwrap().iter().filter(|b| b["kind"] == "figure").collect();
    assert_eq!(figures.len(), 3);
    assert!(figures[0]["caption"].as_str().unwrap().starts_with("Energía FV en CA"));
    assert!(figures.iter().all(|f| f["png_base64"].as_str().is_some_and(|s| s.len() > 1000)));
    // No channels, no section.
    ok("set_fields", json!({"file": fx.file, "edits": [{"pointer": "/report/heatmap_channels", "value": []}]}));
    assert!(!ids("customer_extended").iter().any(|id| id == "carpet_plots"));
    for (lang, kind, format) in [("de", "customer_extended", "pdf"), ("pt-BR", "system_planner", "docx")] {
        let out = fx.dir.join(format!("carpet-{lang}.{format}"));
        ok("set_fields", json!({"file": fx.file, "edits": [{"pointer": "/report/heatmap_channels", "value": ["pv_ac"]}]}));
        ok("export_report", json!({"file": fx.file, "output": out.to_str().unwrap(), "format": format, "lang": lang, "report_type": kind}));
        assert!(std::fs::metadata(&out).unwrap().len() > 20_000);
    }
}

fn write_image(path: &Path, jpeg: bool, (w, h): (u32, u32), exif_rotate: bool) {
    let image = image::RgbImage::from_fn(w, h, |x, y| image::Rgb([(x * 255 / w) as u8, (y * 255 / h) as u8, 120]));
    if jpeg {
        let mut bytes = std::io::Cursor::new(Vec::new());
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut bytes, 90).encode_image(&image).unwrap();
        let mut data = bytes.into_inner();
        if exif_rotate {
            // APP1 Exif segment with orientation 6 (rotate 90° clockwise), big-endian TIFF.
            let exif: Vec<u8> = [&b"Exif\0\0"[..], b"MM\0*\0\0\0\x08", b"\0\x01", b"\x01\x12\0\x03\0\0\0\x01\0\x06\0\0", b"\0\0\0\0"].concat();
            let mut segment = vec![0xFF, 0xE1];
            segment.extend(((exif.len() + 2) as u16).to_be_bytes());
            segment.extend(exif);
            data.splice(2..2, segment);
        }
        std::fs::write(path, data).unwrap();
    } else {
        image.save_with_format(path, image::ImageFormat::Png).unwrap();
    }
}

#[test]
fn pictures_are_stored_in_the_project_and_printed_in_extended_and_planner_reports() {
    let fx = fixture("pictures");
    let png = fx.dir.join("front.png");
    let jpg = fx.dir.join("roof.jpg");
    let tall = fx.dir.join("rotated.jpg");
    write_image(&png, false, (320, 200), false);
    write_image(&jpg, true, (640, 480), false);
    write_image(&tall, true, (300, 100), true);
    let first = ok("report_picture_add", json!({"file": fx.file, "source": png.to_str().unwrap(), "caption": "Front façade"}));
    assert_eq!(first["added"]["id"], "pic-1");
    assert_eq!(first["added"]["mime"], "image/png");
    ok("report_picture_add", json!({"file": fx.file, "source": jpg.to_str().unwrap(), "caption": "Roof from the east"}));
    let third = ok("report_picture_add", json!({"file": fx.file, "source": tall.to_str().unwrap(), "caption": "Rotated by EXIF", "position": 0}));
    assert_eq!(third["pictures"][0]["id"], "pic-3");
    assert_eq!((third["added"]["width"].as_u64().unwrap(), third["added"]["height"].as_u64().unwrap()), (100, 300), "EXIF orientation applied");
    // The images are in the project file's blob store and listed in the project.
    let listing = ok("report_picture_list", json!({"file": fx.file, "include_images": true}));
    assert_eq!(listing["pictures"].as_array().unwrap().len(), 3);
    assert!(listing["pictures"][1]["base64"].as_str().unwrap().len() > 100);
    let project = ok("get_project", json!({"file": fx.file}));
    assert_eq!(project["report"]["pictures"][1]["caption"], "Front façade");
    // Adding pictures keeps the simulation results valid.
    assert!(call("results_summary", json!({"file": fx.file}))["ok"] == json!(true));

    for lang in ["en", "es", "de", "pt-BR"] {
        let titles = ["Pictures", "Imágenes", "Bilder", "Imagens"];
        let title = titles[["en", "es", "de", "pt-BR"].iter().position(|l| *l == lang).unwrap()];
        let short = ok("report_preview", json!({"file": fx.file, "lang": lang, "report_type": "customer_short"}));
        assert!(!short["contents"].as_array().unwrap().iter().any(|s| s["id"] == "pictures"));
        for kind in ["customer_extended", "system_planner"] {
            let view = ok("report_preview", json!({"file": fx.file, "lang": lang, "report_type": kind}));
            let section = view["contents"].as_array().unwrap().iter().find(|s| s["id"] == "pictures").unwrap_or_else(|| panic!("{lang} {kind}"));
            assert_eq!(section["title"], title);
            let captions: Vec<&str> = section["blocks"].as_array().unwrap().iter().map(|b| b["caption"].as_str().unwrap()).collect();
            assert_eq!(captions, ["Rotated by EXIF", "Front façade", "Roof from the east"]);
        }
    }
    for (format, name) in [("pdf", "pictures.pdf"), ("docx", "pictures.docx")] {
        let out = fx.dir.join(name);
        ok("export_report", json!({"file": fx.file, "output": out.to_str().unwrap(), "format": format, "report_type": "system_planner"}));
        assert!(std::fs::metadata(&out).unwrap().len() > 20_000, "{format}");
    }
    // Edit, reorder and remove.
    let moved = ok("report_picture_update", json!({"file": fx.file, "id": "pic-3", "caption": "East roof", "position": 2}));
    assert_eq!(moved["pictures"][2]["caption"], "East roof");
    let removed = ok("report_picture_remove", json!({"file": fx.file, "id": "pic-1"}));
    assert_eq!(removed["pictures"].as_array().unwrap().len(), 2);
    assert_eq!(call("report_picture_remove", json!({"file": fx.file, "id": "pic-1"}))["error"]["code"], "NOT_FOUND");
    // Rejections: not an image, too many characters.
    let text = fx.dir.join("notes.txt");
    std::fs::write(&text, "not an image").unwrap();
    assert_eq!(call("report_picture_add", json!({"file": fx.file, "source": text.to_str().unwrap()}))["error"]["code"], "INVALID_ARGUMENT");
    assert_eq!(call("report_picture_update", json!({"file": fx.file, "id": "pic-2", "caption": "x".repeat(301)}))["error"]["code"], "INVALID_ARGUMENT");
}

#[test]
fn report_settings_default_without_changing_the_simulation() {
    let fx = fixture("defaults");
    let project = ok("get_project", json!({"file": fx.file}));
    assert_eq!(project["report"], json!({"grid_co2_g_per_kwh": 480.0, "show_co2_equivalents": true, "car_g_co2_per_km": 120.0,
        "tree_kg_co2_per_year": 21.0, "heatmap_channels": ["pv_ac"], "pictures": []}));
    // A project file written before the report settings existed still loads with the defaults.
    let mut legacy = project.clone();
    legacy.as_object_mut().unwrap().remove("report");
    let model: solarcraft_model::Project = serde_json::from_value(legacy).unwrap();
    assert_eq!(model.report, solarcraft_model::report::ReportSettings::default());
    let before = ok("results_summary", json!({"file": fx.file}));
    ok("set_fields", json!({"file": fx.file, "edits": [{"pointer": "/report/tree_kg_co2_per_year", "value": 30.0}]}));
    let after = ok("results_summary", json!({"file": fx.file}));
    assert_eq!(before["manifest"]["inputs_hash"], after["manifest"]["inputs_hash"]);
    assert_eq!(before["annual"], after["annual"]);
    assert_eq!(before["balance"], after["balance"]);
}
