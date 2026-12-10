// SPDX-License-Identifier: GPL-3.0-or-later
//! The report states snow, sub-hourly and lifetime settings in every language and shows the snow step
//! in the irradiation table (SIM-011, SIM-013, SIM-014).
use solarcraft_model::Project;
use solarcraft_pv::{irradiance as irr, spa};
use solarcraft_report::{build_view, i18n::Lang, ReportInput, WeatherInfo};
use solarcraft_weather::{Hour, Provenance, Weather};

#[test]
fn optional_simulation_settings_are_described_in_every_language() {
    let (lat, lon) = (47.0, 8.0);
    let obs = spa::Observer::new(lat, lon, 0.0);
    let start = solarcraft_pv::days_from_civil(2025, 1, 1) * 86400;
    let hours = (0..8760).map(|h| {
        let t = start + h * 3600 + 1800;
        let sp = spa::solar_position(t as f64, &obs, 69.0);
        let ghi = irr::clearsky_haurwitz(sp.apparent_zenith) * 0.6;
        let (dni, dhi) = irr::erbs(ghi, sp.apparent_zenith, irr::dni_extra(solarcraft_pv::day_of_year_utc(t as f64) as f64, 1366.1));
        Hour { unix_mid: t, unix_start: None, ghi, dni, dhi, temp_air: if (h / 24) % 365 < 60 { -4.0 } else { 12.0 }, wind: 2.0, pressure: 101325.0 }
    }).collect();
    let w = Weather { latitude: lat, longitude: lon, elevation: 0.0, horizon_applied: false, provenance: Provenance { provider: "t".into(), dataset: "s".into(), url: String::new(), retrieved_unix: 0, licence: "t".into(), notes: vec![] }, hours };
    let mut p = Project::new("t", "t", lat, lon);
    p.weather = Some(solarcraft_model::WeatherRef { hash: "h".into(), provider: "t".into(), summary: String::new() });
    p.loads.profile = solarcraft_model::plant::LoadProfile::Synthetic { profile: solarcraft_model::plant::SyntheticProfile::Residential };
    p.loads.annual_kwh = 3500.0;
    p.set_by_pointer("/simulation/snow", serde_json::json!({"monthly_snowfall_cm": [40.0, 30.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 20.0]})).unwrap();
    p.set_by_pointer("/simulation/sub_hourly", serde_json::json!({"step_min": 5})).unwrap();
    p.set_by_pointer("/simulation/lifetime", serde_json::json!({})).unwrap();
    let r = solarcraft_engine::simulate(&p, &w, "h", None, |_| true).unwrap();
    assert!(r.snow.is_some() && r.sub_hourly.is_some() && r.lifetime.is_some());
    for lang in Lang::ALL {
        let view = build_view(&ReportInput { project: &p, result: &r, weather: WeatherInfo { provider: "x".into(), dataset: "y".into(), licence: "z".into(), horizon_applied: false }, lang, date: (2026, 1, 2), designer: String::new() });
        let text = &view.models_text;
        assert!(text.matches("Marion").count() == 1, "{lang:?}: {text}");
        assert!(!text.contains("{}"), "{lang:?}: {text}");
        if lang != Lang::En {
            for english in ["Snow cover loss", "Sub-hourly check", "Lifetime yield over"] { assert!(!text.contains(english), "{lang:?} still English: {text}"); }
        }
        assert_eq!(view.irr_rows.len(), r.irradiance_ledger.len());
        assert!(view.irr_rows.iter().all(|row| row[0] != "After snow cover"), "{lang:?} snow row label is not the engine's English label");
    }
}
