// SPDX-License-Identifier: GPL-3.0-or-later
//! Module-level conversion (microinverters) and the frozen default result.
use solarcraft_engine::simulate;
use solarcraft_model::Project;
use solarcraft_pv::{irradiance as irr, spa};
use solarcraft_weather::{Hour, Provenance, Weather};

fn synthetic(lat: f64, lon: f64) -> Weather {
    let obs = spa::Observer::new(lat, lon, 0.0);
    let start = solarcraft_pv::days_from_civil(2025, 1, 1) * 86400;
    let hours = (0..8760).map(|h| {
        let t = start + h * 3600 + 1800;
        let sp = spa::solar_position(t as f64, &obs, 69.0);
        let ghi = irr::clearsky_haurwitz(sp.apparent_zenith) * if h % 7 == 0 { 0.3 } else { 1.0 };
        let (dni, dhi) = irr::erbs(ghi, sp.apparent_zenith, irr::dni_extra(solarcraft_pv::day_of_year_utc(t as f64) as f64, 1366.1));
        Hour { unix_mid: t, unix_start: None, ghi, dni, dhi, temp_air: 15.0 + 10.0 * ((h as f64 / 24.0 - 15.0) * std::f64::consts::TAU / 24.0).sin(), wind: 2.0, pressure: 101325.0 }
    }).collect();
    Weather { latitude: lat, longitude: lon, elevation: 0.0, horizon_applied: false, provenance: Provenance { provider: "synthetic".into(), dataset: "Haurwitz".into(), url: String::new(), retrieved_unix: 0, licence: "test".into(), notes: vec![] }, hours }
}

fn project(lat: f64, lon: f64, kwp: f64) -> Project {
    let mut p = Project::new("t", "t", lat, lon);
    p.set_by_pointer("/arrays/0/target_kwp", serde_json::json!(kwp)).unwrap();
    p.weather = Some(solarcraft_model::WeatherRef { hash: "h".into(), provider: "synthetic".into(), summary: String::new() });
    p
}

/// Annual AC of a default project, frozen before the electrical-plant work (ELEC-004/010/011/014);
/// re-recorded when the CEC module fit adopted SAM's temperature-equation constant (annual AC −0.005 to −0.008 %).
#[test]
fn default_project_annual_ac_is_frozen() {
    let r = simulate(&project(40.4, -3.7, 6.0), &synthetic(40.4, -3.7), "h", None, |_| true).unwrap();
    assert_eq!(r.annual.ac_kwh.to_bits(), 0x40c56ff921f46358, "{:#x} {}", r.annual.ac_kwh.to_bits(), r.annual.ac_kwh);
}

const CURVE: [[f64; 2]; 7] = [[0.05, 0.90], [0.10, 0.935], [0.20, 0.955], [0.30, 0.965], [0.50, 0.97], [0.75, 0.968], [1.0, 0.965]];

fn roof_project(chimney_h: Option<f64>) -> Project {
    let mut p = project(40.4, -3.7, 10.0);
    let obstacles = if chimney_h.is_some() { serde_json::json!([[[4.6, 1.0], [5.4, 1.0], [5.4, 1.8], [4.6, 1.8]]]) } else { serde_json::json!([]) };
    let heights = chimney_h.map_or(serde_json::json!([]), |h| serde_json::json!([h]));
    p.set_by_pointer("/arrays/0/roof", serde_json::json!({
        "face": {"outline": [[0.0, 0.0], [10.0, 0.0], [10.0, 6.0], [0.0, 6.0]], "obstacles": obstacles, "obstacle_heights": heights},
        "params": {"module_length": 0.0, "module_width": 0.0, "orientation": "best", "gap_x": 0.02, "gap_y": 0.02, "setback": 0.3, "obstacle_clearance": 0.2, "search_step": 0.05},
        "modules": [], "orientation": "best", "inputs_key": ""})).unwrap();
    p
}

/// The same modules on a string inverter (6 per string) or on one microinverter per module. Both
/// inverters share the efficiency curve and the DC/AC ratio, and have no night consumption.
fn plant(mut p: Project, micro: bool) -> Project {
    use solarcraft_model::equipment::InverterSpec;
    let roof = p.arrays[0].roof.as_ref().map_or(18, |r| r.modules.len());
    let total = (roof / 6 * 6).clamp(6, 36) as u32;
    let micro_ac = 400.0 / 1.15;
    let mut inv = InverterSpec::generic(5.0);
    inv.efficiency_curve = CURVE.to_vec();
    inv.night_w = 0.0;
    if micro {
        inv.id = "micro".into();
        inv.pac_max_w = micro_ac;
        inv.mppt_v_min = 30.0;
        inv.mppt_v_max = 60.0;
        inv.v_dc_max = 65.0;
        inv.mppt_count = 1;
        inv.i_max_per_mppt = 12.0;
        inv.modules_per_unit = Some(1);
    } else {
        inv.id = "string".into();
        inv.pac_max_w = micro_ac * f64::from(total);
        inv.mppt_count = 1;
        inv.i_max_per_mppt = 200.0;
    }
    let id = inv.id.clone();
    p.library.inverters.push(inv);
    let (mps, strings) = if micro { (1, total) } else { (6, total / 6) };
    for (pointer, value) in [("/arrays/0/inverter_id", serde_json::json!(id)), ("/arrays/0/inverter_count", serde_json::json!(1)),
        ("/arrays/0/modules_per_string", serde_json::json!(mps)), ("/arrays/0/strings", serde_json::json!(strings))] {
        p.set_by_pointer(pointer, value).unwrap();
    }
    p
}

fn annual_ac(p: &Project) -> f64 {
    let errors: Vec<_> = solarcraft_model::validate::validate(p).into_iter().filter(|i| matches!(i.severity, solarcraft_model::validate::Severity::Error)).collect();
    assert!(errors.is_empty(), "{errors:?}");
    simulate(p, &synthetic(40.4, -3.7), "h", None, |_| true).unwrap().annual.ac_kwh
}

#[test]
fn unshaded_microinverters_match_a_string_system_with_the_same_efficiency() {
    let string = annual_ac(&plant(roof_project(None), false));
    let micro = annual_ac(&plant(roof_project(None), true));
    println!("unshaded: micro {micro:.2} string {string:.2} kWh ({:+.3} %)", 100.0 * (micro / string - 1.0));
    assert!((micro / string - 1.0).abs() < 0.005, "micro {micro} string {string}");
}

#[test]
fn partially_shaded_microinverters_out_yield_the_string_system() {
    let string = annual_ac(&plant(roof_project(Some(2.5)), false));
    let micro = annual_ac(&plant(roof_project(Some(2.5)), true));
    println!("shaded: micro {micro:.2} string {string:.2} kWh ({:+.3} %)", 100.0 * (micro / string - 1.0));
    assert!(micro > string * 1.005, "micro {micro} string {string}");
    // Shade does not change the string-level result of the unshaded layout.
    assert!(annual_ac(&plant(roof_project(None), false)) > string);
}
