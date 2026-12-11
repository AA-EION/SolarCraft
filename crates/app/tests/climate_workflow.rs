// SPDX-License-Identifier: GPL-3.0-or-later
//! Weather import formats, multi-year simulation, P50/P90, horizon import, monthly albedo and DST rules,
//! all through the JSON API (the same path the CLI, MCP server and shells use).
use serde_json::{json, Value};
use solarcraft_app as app;
use std::path::PathBuf;

fn call(method: &str, args: Value) -> Value {
    app::api::dispatch(method, &args, &mut |_| true).unwrap_or_else(|e| panic!("{method}: {} ({})", e.message, e.code))
}
fn call_err(method: &str, args: Value) -> (String, String) {
    let e = app::api::dispatch(method, &args, &mut |_| true).expect_err(method);
    (e.code.to_string(), e.message)
}

struct Fixture { dir: PathBuf, file: PathBuf }
impl Fixture {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("sc-climate-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("p.solarcraft");
        call("create_project", json!({"file": file, "name": "Climate", "latitude": 48.0, "longitude": 15.0, "target_kwp": 5}));
        Fixture { dir, file }
    }
    fn write(&self, name: &str, text: &str) -> PathBuf { let p = self.dir.join(name); std::fs::write(&p, text).unwrap(); p }
    fn project(&self) -> Value { call("get_project", json!({"file": self.file})) }
    fn ac_kwh(&self) -> f64 { call("simulate", json!({"file": self.file}))["annual"]["ac_kwh"].as_f64().unwrap() }
}
impl Drop for Fixture { fn drop(&mut self) { let _ = std::fs::remove_dir_all(&self.dir); } }

/// Hourly CSV (UTC interval-start timestamps; import with `utc_offset_h: 0`) from the clear-sky demo series, GHI/DNI/DHI scaled.
fn csv_year(year: i64, scale: f64, keep_leap_day: bool) -> String {
    let w = solarcraft_weather::synthetic_clear_sky(48.0, 15.0, year);
    let mut out = String::from("timestamp,GHI,DHI,DNI,Temperature,Wind Speed\n");
    for h in &w.hours {
        let local_start = h.unix_mid - 1800;
        let (y, m, d) = solarcraft_pv::civil_from_days(local_start.div_euclid(86400));
        if m == 2 && d == 29 && !keep_leap_day { continue; }
        if y != year { continue; }
        let hh = local_start.rem_euclid(86400) / 3600;
        out.push_str(&format!("{y}-{m:02}-{d:02} {hh:02}:00,{:.2},{:.2},{:.2},{:.1},{:.1}\n", h.ghi * scale, h.dhi * scale, h.dni * scale, h.temp_air, h.wind));
    }
    out
}

fn wbv_bytes() -> Vec<u8> {
    let mut weather = vec![0; 2517 + 8760 * 12];
    weather[512..520].copy_from_slice(b"\x07T;G;WGS");
    weather[768..772].copy_from_slice(&1_i32.to_le_bytes());
    weather[772..776].copy_from_slice(&8760_i32.to_le_bytes());
    for (offset, number) in [(781, 48.0_f64), (789, -15.0), (866, 200.0), (948, -1.0)] {
        weather[offset..offset + 8].copy_from_slice(&number.to_le_bytes());
    }
    for (i, row) in weather[2517..].as_chunks_mut::<12>().0.iter_mut().enumerate() {
        let day = (i / 24) as f64;
        let hour = (i % 24) as f64;
        let ghi: f32 = if (6.0..=18.0).contains(&hour) { (700.0 * ((hour - 6.0) / 12.0 * std::f64::consts::PI).sin() * (0.6 + 0.4 * (day / 58.0 * std::f64::consts::PI).sin().abs())) as f32 } else { 0.0 };
        row[0..4].copy_from_slice(&12_f32.to_le_bytes());
        row[4..8].copy_from_slice(&ghi.to_le_bytes());
        row[8..12].copy_from_slice(&2_f32.to_le_bytes());
    }
    weather
}

fn tmy3_classic() -> String {
    let mut s = String::from("123456,\"SYNTH\",XX,0.0,48.0,15.0,200\nDate (MM/DD/YYYY),Time (HH:MM),GHI (W/m^2),GHI source,DNI (W/m^2),DNI source,DHI (W/m^2),DHI source,Dry-bulb (C),Wspd (m/s),Pressure (mbar)\n");
    let w = solarcraft_weather::synthetic_clear_sky(48.0, 15.0, 2025);
    for h in &w.hours {
        // Hour-ending local standard time (here UTC).
        let end = h.unix_mid + 1800;
        let (y, m, d) = solarcraft_pv::civil_from_days((end - 1).div_euclid(86400));
        let hh = (end - y_day_start(end - 1)) / 3600;
        if y != 2025 { continue; }
        s.push_str(&format!("{m:02}/{d:02}/{y},{hh:02}:00,{:.1},1,{:.1},1,{:.1},1,{:.1},{:.1},1000\n", h.ghi, h.dni, h.dhi, h.temp_air, h.wind));
    }
    s
}
fn y_day_start(t: i64) -> i64 { t.div_euclid(86400) * 86400 }

#[test]
fn generic_csv_tmy3_and_wbv_import_through_the_same_api_path() {
    let f = Fixture::new("formats");
    // Generic CSV with timestamps in UTC (the site default would be UTC+1).
    let csv = f.write("w.csv", &csv_year(2023, 1.0, false));
    let r = call("import_weather", json!({"file": f.file, "source": csv, "utc_offset_h": 0}));
    assert_eq!(r["qc"]["hours"], 8760);
    assert_eq!(r["qc"]["night_irradiance"], 0, "{r}");
    assert!(r["weather_ref"]["provider"].as_str().unwrap().contains("CSV"));
    let csv_ac = f.ac_kwh();
    assert!(csv_ac > 3000.0, "{csv_ac}");

    // Explicit options: a wrong UTC offset is visible in the quality check (night irradiance).
    let r = call("import_weather", json!({"file": f.file, "source": csv, "format": "csv", "utc_offset_h": 6.0}));
    assert!(r["qc"]["night_irradiance"].as_u64().unwrap() > 24, "{r}");
    call("import_weather", json!({"file": f.file, "source": csv, "utc_offset_h": 0.0, "timestamp": "start"}));
    assert_eq!(f.ac_kwh().to_bits(), csv_ac.to_bits());

    // TMY3 (classic NREL layout, hour-ending local standard time).
    let tmy = f.write("w.tmy3.csv", &tmy3_classic());
    let r = call("import_weather", json!({"file": f.file, "source": tmy}));
    assert_eq!(r["weather_ref"]["provider"], "TMY3 file", "{r}");
    assert_eq!(r["qc"]["hours"], 8760);
    assert_eq!(r["qc"]["night_irradiance"], 0, "{r}");
    let tmy_ac = f.ac_kwh();
    assert!((tmy_ac / csv_ac - 1.0).abs() < 0.01, "{tmy_ac} vs {csv_ac}");

    // PV*SOL .wbv file (reuses the PV*SOL importer's reader).
    let wbv = f.dir.join("site.wbv");
    std::fs::write(&wbv, wbv_bytes()).unwrap();
    let r = call("import_weather", json!({"file": f.file, "source": wbv}));
    assert_eq!(r["weather_ref"]["provider"], "PV*SOL weather file (WBV)", "{r}");
    assert_eq!(r["qc"]["hours"], 8760);
    assert!(f.ac_kwh() > 500.0);

    // Errors are reported with a stable code.
    let bad = f.write("bad.csv", "timestamp,GHI\n2023-01-01 00:00,0\n");
    assert_eq!(call_err("import_weather", json!({"file": f.file, "source": bad})).0, "WEATHER_PARSE");
    assert_eq!(call_err("import_weather", json!({"file": f.file, "source": csv, "format": "xml"})).0, "INVALID_ARGUMENT");
}

#[test]
fn leap_day_is_dropped_with_a_warning_in_the_import_notes() {
    let f = Fixture::new("leap");
    let csv = f.write("leap.csv", &csv_year(2024, 1.0, true));
    let r = call("import_weather", json!({"file": f.file, "source": csv, "utc_offset_h": 0}));
    assert_eq!(r["qc"]["hours"], 8760);
    assert!(r["notes"].as_array().unwrap().iter().any(|n| n.as_str().unwrap().contains("29 February")), "{r}");
}

#[test]
fn multi_year_weather_statistics_and_p50_p90_without_touching_the_default_run() {
    let f = Fixture::new("years");
    call("use_demo_weather", json!({"file": f.file}));
    let before = call("simulate", json!({"file": f.file}));
    let scales = [(2019, 0.96), (2020, 1.04), (2021, 0.92), (2022, 1.0)];
    let sources: Vec<Value> = scales.iter().map(|(y, s)| json!(f.write(&format!("y{y}.csv"), &csv_year(*y, *s, false)))).collect();
    let r = call("import_weather_years", json!({"file": f.file, "sources": sources, "utc_offset_h": 0}));
    assert_eq!(r["imported"].as_array().unwrap().len(), 4);
    assert_eq!(r["weather_years"].as_array().unwrap().iter().map(|y| y["year"].as_i64().unwrap()).collect::<Vec<_>>(), vec![2019, 2020, 2021, 2022]);

    // Default single-year run unchanged: same inputs hash, same energy.
    let after = call("simulate", json!({"file": f.file}));
    assert_eq!(after["manifest"]["inputs_hash"], before["manifest"]["inputs_hash"]);
    assert_eq!(after["annual"]["ac_kwh"].as_f64().unwrap().to_bits(), before["annual"]["ac_kwh"].as_f64().unwrap().to_bits());

    let years = call("simulate_years", json!({"file": f.file}));
    let list: Vec<f64> = years["years"].as_array().unwrap().iter().map(|y| y["ac_kwh"].as_f64().unwrap()).collect();
    assert_eq!(list.len(), 4);
    // 2021 (0.92) < 2019 (0.96) < 2022 (1.0) < 2020 (1.04)
    assert!(list[2] < list[0] && list[0] < list[3] && list[3] < list[1], "{list:?}");
    let mean = list.iter().sum::<f64>() / 4.0;
    let sd = (list.iter().map(|v| (v - mean).powi(2)).sum::<f64>() / 3.0).sqrt();
    let stats = &years["ac_kwh"];
    assert!((stats["mean"].as_f64().unwrap() - mean).abs() < 1e-9);
    assert!((stats["std_dev"].as_f64().unwrap() - sd).abs() < 1e-9);
    assert_eq!((stats["min"].as_f64().unwrap(), stats["max"].as_f64().unwrap()), (list[2], list[1]));
    assert_eq!(stats["years"], 4);

    // P50/P90/P99 from the measured inter-annual variability.
    let u = call("yield_uncertainty", json!({"file": f.file, "exceedance_pct": [50, 75, 90, 95, 99]}));
    assert_eq!(u["sigma"]["iav_source"], "multi_year");
    let iav = sd / mean * 100.0;
    assert!((u["sigma"]["iav_pct"].as_f64().unwrap() - iav).abs() < 1e-9);
    let (w, t, m, s, o) = (3.0_f64, 1.5_f64, 1.5_f64, 1.0_f64, 1.0_f64);
    let total = (iav.powi(2) + w * w + t * t + m * m + s * s + o * o).sqrt();
    assert!((u["sigma"]["total_pct"].as_f64().unwrap() - total).abs() < 1e-9);
    let at = |p: f64| u["exceedance"].as_array().unwrap().iter().find(|e| e["p"] == p).unwrap()["ac_kwh"].as_f64().unwrap();
    assert!((u["p50_ac_kwh"].as_f64().unwrap() - mean).abs() < 1e-9);
    assert!((at(50.0) - mean).abs() < 1e-9);
    assert!((at(90.0) - mean * (1.0 - 1.2816 * total / 100.0)).abs() < 1e-6);
    assert!((at(99.0) - mean * (1.0 - 2.3263 * total / 100.0)).abs() < 1e-6);
    assert!(at(99.0) < at(95.0) && at(95.0) < at(90.0) && at(90.0) < at(75.0) && at(75.0) < at(50.0));

    // N-year average: σ_iav / √N, and user-entered components replace the defaults. Deterministic.
    let u10 = call("yield_uncertainty", json!({"file": f.file, "years_averaged": 10, "weather_data_pct": 2.0, "other_pct": 0}));
    let total10 = ((iav / 10f64.sqrt()).powi(2) + 4.0 + t * t + m * m + s * s).sqrt();
    assert!((u10["sigma"]["total_pct"].as_f64().unwrap() - total10).abs() < 1e-9);
    assert_eq!(call("yield_uncertainty", json!({"file": f.file, "years_averaged": 10, "weather_data_pct": 2.0, "other_pct": 0}))["exceedance"], u10["exceedance"]);

    // Project-level inputs are stored with the project and do not invalidate the results.
    call("set_fields", json!({"file": f.file, "edits": [{"pointer": "/uncertainty", "value": {"soiling_pct": 2.5, "years_averaged": 20}}]}));
    let again = call("simulate", json!({"file": f.file}));
    assert_eq!(again["manifest"]["inputs_hash"], before["manifest"]["inputs_hash"]);
    let stored = call("yield_uncertainty", json!({"file": f.file}));
    assert_eq!(stored["inputs"]["soiling_pct"], 2.5);
    assert_eq!(stored["sigma"]["years_averaged"], 20);

    // Basis "primary" ignores the weather years (user σ applies); an invalid request fails clearly.
    let primary = call("yield_uncertainty", json!({"file": f.file, "basis": "primary", "iav_sigma_pct": 4.0}));
    assert_eq!(primary["sigma"]["iav_source"], "user");
    assert!((primary["p50_ac_kwh"].as_f64().unwrap() - before["annual"]["ac_kwh"].as_f64().unwrap()).abs() < 1e-9);
    assert_eq!(call_err("yield_uncertainty", json!({"file": f.file, "exceedance_pct": [120]})).0, "INVALID_ARGUMENT");
    assert_eq!(call_err("yield_uncertainty", json!({"file": f.file, "soiling_pct": -3})).0, "INVALID_ARGUMENT");
}

#[test]
fn one_multi_year_csv_becomes_several_weather_years_and_p50_needs_the_simulation_otherwise() {
    let f = Fixture::new("multicsv");
    let body: String = [(2020, 0.97), (2021, 1.03), (2022, 1.0)].iter().enumerate()
        .map(|(i, (y, s))| { let c = csv_year(*y, *s, false); if i == 0 { c } else { c.split_once('\n').unwrap().1.to_string() } }).collect();
    let all = f.write("all.csv", &body);
    // A single-year import refuses a multi-year file and points to the multi-year method.
    let (code, message) = call_err("import_weather", json!({"file": f.file, "source": all}));
    assert_eq!(code, "WEATHER_PARSE");
    assert!(message.contains("import_weather_years"), "{message}");
    let r = call("import_weather_years", json!({"file": f.file, "sources": [all], "utc_offset_h": 0}));
    assert_eq!(r["weather_years"].as_array().unwrap().len(), 3);
    // No primary weather: the years alone are enough.
    let years = call("simulate_years", json!({"file": f.file}));
    assert_eq!(years["years"].as_array().unwrap().len(), 3);
    let u = call("yield_uncertainty", json!({"file": f.file}));
    assert_eq!(u["sigma"]["iav_source"], "multi_year");
    // Without any weather years, P50 needs the simulation, and a default σ is flagged.
    let g = Fixture::new("noyears");
    call("use_demo_weather", json!({"file": g.file}));
    assert_eq!(call_err("yield_uncertainty", json!({"file": g.file})).0, "NO_RESULTS");
    let ac = g.ac_kwh();
    let u = call("yield_uncertainty", json!({"file": g.file}));
    assert_eq!(u["sigma"]["iav_source"], "default");
    assert!((u["p50_ac_kwh"].as_f64().unwrap() - ac).abs() < 1e-9);
    assert_eq!(call_err("simulate_years", json!({"file": g.file})).0, "NO_WEATHER_YEARS");
    assert_eq!(call_err("yield_uncertainty", json!({"file": g.file, "basis": "multi_year"})).0, "NO_WEATHER_YEARS");
    // Two files for the same year need distinct labels.
    let a = g.write("a.csv", &csv_year(2020, 1.0, false));
    assert_eq!(call_err("import_weather_years", json!({"file": g.file, "sources": [a, a], "utc_offset_h": 0})).0, "WEATHER_PARSE");
    call("import_weather_years", json!({"file": g.file, "sources": [a, a], "years": [1, 2], "utc_offset_h": 0}));
}

#[test]
fn horizon_import_formats_set_points_and_engine_use() {
    let f = Fixture::new("horizon");
    call("use_demo_weather", json!({"file": f.file}));
    let base = f.ac_kwh();

    let csv = f.write("h.csv", "azimuth,elevation\n0,30\n90,30\n180,30\n270,30\n");
    let r = call("import_horizon", json!({"file": f.file, "source": csv}));
    assert_eq!(r["horizon"]["point_count"], 4);
    assert_eq!(r["horizon"]["source"], "h.csv");
    assert_eq!(f.project()["site"]["horizon"]["points"][1], json!([90.0, 30.0]));
    let blocked = f.ac_kwh();
    assert!(blocked < base * 0.85, "{blocked} vs {base}");

    // PVsyst .hor text: 0° = south, so ±180° is north.
    let hor = f.write("site.hor", "PVsyst horizon\nName: Test\nAzimuth Height\n-180 5\n-90 8\n0 20\n90 8\n180 5\n");
    let r = call("import_horizon", json!({"file": f.file, "source": hor, "format": "pvsyst_hor", "label": "my hor"}));
    assert_eq!(r["horizon"]["source"], "my hor");
    assert_eq!(f.project()["site"]["horizon"]["points"], json!([[0.0, 5.0], [90.0, 8.0], [180.0, 20.0], [270.0, 8.0]]));

    // Meteonorm/Horicatcher-style two-column text.
    let two = f.write("m.txt", "Horizon\n  0.0  3\n 120.0 4\n 240.0 3.5\n");
    call("import_horizon", json!({"file": f.file, "source": two, "format": "two_column"}));
    assert_eq!(f.project()["site"]["horizon"]["points"].as_array().unwrap().len(), 3);

    // Direct points, validation, clearing.
    call("set_horizon", json!({"file": f.file, "points": [[0, 0], [180, 0]], "source": "flat"}));
    assert_eq!(f.ac_kwh().to_bits(), base.to_bits(), "a 0° horizon must not change the yield");
    for (points, what) in [(json!([[90, 5], [10, 5]]), "unsorted"), (json!([[0, 5], [0, 6]]), "duplicate"), (json!([[0, 95], [180, 5]]), "elevation"),
        (json!([[0, 5], [360, 5]]), "azimuth"), (json!([[0, 5]]), "too few")] {
        assert_eq!(call_err("set_horizon", json!({"file": f.file, "points": points}))
            .0, "INVALID_VALUE", "{what}");
    }
    assert_eq!(call_err("import_horizon", json!({"file": f.file, "source": f.write("bad.csv", "0,5\n10,99\n")})).0, "HORIZON_PARSE");
    // A line traced on a calibrated panorama photo (10 px per degree, north at x = 600).
    let r = call("horizon_from_photo", json!({"file": f.file, "label": "roof photo",
        "trace": [[600, 850], [1500, 700], [2400, 905], [3590, 880]],
        "calibration": {"x": [[0, 300], [3600, 660]], "y": [[900, 0], [800, 10]]}}));
    assert_eq!(r["horizon"]["points"], json!([[0.0, 5.0], [90.0, 20.0], [180.0, 0.0], [299.0, 2.0]]), "{r}");
    assert_eq!(f.project()["site"]["horizon"]["source"], "roof photo");
    assert!(f.ac_kwh() < base, "a 20° eastern horizon must cost yield");
    assert_eq!(call_err("horizon_from_photo", json!({"file": f.file, "trace": [[0, 0], [1, 1]],
        "calibration": {"x": [[0, 0], [0, 90]], "y": [[900, 0], [800, 10]]}})).0, "HORIZON_PARSE");
    call("set_horizon", json!({"file": f.file, "points": null}));
    assert!(f.project()["site"].get("horizon").is_none());
    // The generic pointer editor works too, and validation flags bad values.
    let r = call("set_fields", json!({"file": f.file, "edits": [{"pointer": "/site/horizon", "value": {"source": "x", "points": [[0, 5], [90, 99]]}}]}));
    assert!(r["issues"].as_array().unwrap().iter().any(|i| i["code"] == "SITE_HORIZON_INVALID"), "{r}");
}

#[test]
fn monthly_albedo_changes_only_its_months() {
    let f = Fixture::new("albedo");
    call("use_demo_weather", json!({"file": f.file}));
    let base = call("simulate", json!({"file": f.file}));
    // All months equal to the fixed value: identical results (and the same inputs hash is not required).
    call("set_albedo_monthly", json!({"file": f.file, "values": vec![0.2; 12]}));
    assert_eq!(f.ac_kwh().to_bits(), base["annual"]["ac_kwh"].as_f64().unwrap().to_bits());
    let mut winter = [0.2; 12];
    winter[11] = 0.7;
    winter[0] = 0.7;
    winter[1] = 0.7;
    call("set_albedo_monthly", json!({"file": f.file, "values": winter}));
    let snow = call("simulate", json!({"file": f.file}));
    assert!(snow["annual"]["poa_kwh_m2"].as_f64().unwrap() > base["annual"]["poa_kwh_m2"].as_f64().unwrap());
    assert_eq!(f.project()["site"]["albedo"]["value"], 0.2, "the fixed value stays");
    assert_eq!(call_err("set_albedo_monthly", json!({"file": f.file, "values": vec![0.2; 11]})).0, "INVALID_ARGUMENT");
    assert_eq!(call_err("set_albedo_monthly", json!({"file": f.file, "values": vec![1.5; 12]})).0, "INVALID_VALUE");
    call("set_albedo_monthly", json!({"file": f.file, "values": null}));
    assert!(f.project()["site"].get("albedo_monthly").is_none());
    assert_eq!(f.ac_kwh().to_bits(), base["annual"]["ac_kwh"].as_f64().unwrap().to_bits());
    // Pointer editing and validation.
    let r = call("set_fields", json!({"file": f.file, "edits": [{"pointer": "/site/albedo_monthly", "value": [0.1,0.1,0.1,0.1,0.1,0.1,0.1,0.1,0.1,0.1,0.1,2.0]}]}));
    assert!(r["issues"].as_array().unwrap().iter().any(|i| i["code"] == "SITE_ALBEDO_MONTHLY_RANGE"), "{r}");
}

#[test]
fn dst_rule_is_a_site_setting_and_old_projects_load_unchanged() {
    let f = Fixture::new("dst");
    let json = f.project();
    for key in ["albedo_monthly", "horizon", "dst"] { assert!(json["site"].get(key).is_none(), "{key}"); }
    for key in ["weather_years", "uncertainty"] { assert!(json.get(key).is_none(), "{key}"); }
    call("set_fields", json!({"file": f.file, "edits": [{"pointer": "/site/dst", "value": "eu"}]}));
    assert_eq!(f.project()["site"]["dst"], "eu");
    assert!(app::api::dispatch("set_fields", &json!({"file": f.file, "edits": [{"pointer": "/site/dst", "value": "mars"}]}), &mut |_| true).is_err());
    call("set_fields", json!({"file": f.file, "edits": [{"pointer": "/site/dst", "value": "none"}]}));
    assert!(f.project()["site"].get("dst").is_none());
}
