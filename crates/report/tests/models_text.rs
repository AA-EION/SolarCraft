// SPDX-License-Identifier: GPL-3.0-or-later
//! The report names the selected incidence angle, cell temperature and irradiance split models.
use solarcraft_model::Project;
use solarcraft_pv::{irradiance as irr, spa};
use solarcraft_report::{build_view, i18n::Lang, ReportInput, WeatherInfo};
use solarcraft_weather::{Hour, Provenance, Weather};

#[test]
fn models_text_follows_the_simulation_settings() {
    let (lat, lon) = (40.0, -3.7);
    let obs = spa::Observer::new(lat, lon, 0.0);
    let start = solarcraft_pv::days_from_civil(2025, 1, 1) * 86400;
    let hours = (0..8760).map(|h| {
        let t = start + h * 3600 + 1800;
        let sp = spa::solar_position(t as f64, &obs, 69.0);
        let ghi = irr::clearsky_haurwitz(sp.apparent_zenith) * 0.7;
        let (dni, dhi) = irr::erbs(ghi, sp.apparent_zenith, irr::dni_extra(solarcraft_pv::day_of_year_utc(t as f64) as f64, 1366.1));
        Hour { unix_mid: t, unix_start: None, ghi, dni, dhi, temp_air: 14.0, wind: 2.0, pressure: 101325.0 }
    }).collect();
    let w = Weather { latitude: lat, longitude: lon, elevation: 0.0, horizon_applied: false, provenance: Provenance { provider: "t".into(), dataset: "s".into(), url: String::new(), retrieved_unix: 0, licence: "t".into(), notes: vec![] }, hours };
    let mut p = Project::new("t", "t", lat, lon);
    p.weather = Some(solarcraft_model::WeatherRef { hash: "h".into(), provider: "t".into(), summary: String::new() });
    let r = solarcraft_engine::simulate(&p, &w, "h", None, |_| true).unwrap();
    let text = |p: &Project, lang| build_view(&ReportInput { project: p, result: &r, weather: WeatherInfo { provider: "x".into(), dataset: "y".into(), licence: "z".into(), horizon_applied: false }, lang, date: (2026, 1, 2), designer: String::new() }).models_text;
    let default = text(&p, Lang::En);
    assert!(default.contains("Reflection: physical incidence-angle model. Module:") && default.contains("Temperature: Faiman. Inverter"), "{default}");
    assert!(!default.contains("Irradiance split"));
    p.set_by_pointer("/simulation/iam", serde_json::json!({"type": "ashrae", "b0": 0.07})).unwrap();
    p.set_by_pointer("/simulation/cell_temperature", serde_json::json!({"type": "noct", "noct_c": 47.0, "wind_correction": true})).unwrap();
    p.set_by_pointer("/simulation/thermal_time_constant_min", serde_json::json!(20.0)).unwrap();
    p.set_by_pointer("/simulation/diffuse_model", serde_json::json!("boland")).unwrap();
    let en = text(&p, Lang::En);
    for part in ["ASHRAE incidence-angle model (b0 = 0.070)", "NOCT 47.0 °C, wind-corrected", "time constant 20.0 min", "Irradiance split: Boland"] { assert!(en.contains(part), "{en}"); }
    for lang in [Lang::Es, Lang::De, Lang::PtBr] {
        let t = text(&p, lang);
        assert!(t.contains("ASHRAE") && t.contains("NOCT 47") && t.contains("Boland") && !t.contains("%IAM%") && !t.contains("%TEMP%"), "{t}");
    }
}
