// SPDX-License-Identifier: GPL-3.0-or-later
//! Site climate features (monthly albedo, site horizon, DST mapping) must leave
//! the default simulation bit-for-bit unchanged, and must act when set.
use solarcraft_engine::simulate;
use solarcraft_model::climate::{DstRule, HorizonProfile};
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

fn project(lat: f64, lon: f64) -> Project {
    let mut p = Project::new("t", "t", lat, lon);
    p.set_by_pointer("/arrays/0/target_kwp", serde_json::json!(10.0)).unwrap();
    p.weather = Some(solarcraft_model::WeatherRef { hash: "h".into(), provider: "synthetic".into(), summary: String::new() });
    p
}

fn fingerprint(p: &Project, w: &Weather) -> (u64, u64, u64) {
    let r = simulate(p, w, "h", None, |_| true).unwrap();
    let hourly: f64 = r.hourly.ac_w.iter().map(|&v| f64::from(v)).sum();
    (r.annual.ac_kwh.to_bits(), r.annual.poa_kwh_m2.to_bits(), hourly.to_bits())
}

#[test]
fn defaults_leave_results_and_project_json_unchanged() {
    // Golden values recorded from the engine before the climate features existed;
    // re-recorded when the CEC module fit adopted SAM's temperature-equation constant (annual AC −0.005 to −0.008 %).
    const GOLDEN: [(f64, f64, (u64, u64, u64)); 3] = [
        (52.52, 13.405, (4670278310115353612, 4656649681442986907, 4715146564035341312)),
        (4.711, -74.072, (4671112785055871181, 4657534928477571124, 4716022603880556960)),
        (-33.87, 151.2, (4670886070210455717, 4657302601393164091, 4715801202664502912)),
    ];
    for (lat, lon, golden) in GOLDEN {
        let p = project(lat, lon);
        let json = serde_json::to_string(&p).unwrap();
        for key in ["albedo_monthly", "\"horizon\"", "\"dst\"", "weather_years", "uncertainty"] {
            assert!(!json.contains(key), "default project JSON must not contain {key}");
        }
        let got = fingerprint(&p, &synthetic(lat, lon));
        assert_eq!(got, golden, "{lat},{lon}");
    }
}

fn run(p: &Project, w: &Weather) -> solarcraft_engine::SimResult { simulate(p, w, "h", None, |_| true).unwrap() }

#[test]
fn monthly_albedo_equal_to_fixed_value_is_bit_identical_and_month_specific_otherwise() {
    let (lat, lon) = (52.52, 13.405);
    let w = synthetic(lat, lon);
    let base = run(&project(lat, lon), &w);
    let mut same = project(lat, lon);
    same.site.albedo_monthly = Some([same.site.albedo.value; 12]);
    let same = run(&same, &w);
    assert_eq!(same.annual.ac_kwh.to_bits(), base.annual.ac_kwh.to_bits());
    assert_eq!(same.annual.poa_kwh_m2.to_bits(), base.annual.poa_kwh_m2.to_bits());

    let mut snowy = project(lat, lon);
    let mut months = [0.2; 12];
    months[0] = 0.8; // January only
    snowy.site.albedo_monthly = Some(months);
    let snowy = run(&snowy, &w);
    assert!(snowy.monthly[0].poa_kwh_m2 > base.monthly[0].poa_kwh_m2 * 1.01, "{} vs {}", snowy.monthly[0].poa_kwh_m2, base.monthly[0].poa_kwh_m2);
    for m in 1..12 { assert_eq!(snowy.monthly[m].poa_kwh_m2.to_bits(), base.monthly[m].poa_kwh_m2.to_bits(), "month {}", m + 1); }
    assert!(snowy.annual.ac_kwh > base.annual.ac_kwh);
}

#[test]
fn site_horizon_shades_arrays_without_their_own_and_loses_to_array_horizon() {
    let (lat, lon) = (52.52, 13.405);
    let w = synthetic(lat, lon);
    let base = run(&project(lat, lon), &w);
    let mut p = project(lat, lon);
    p.site.horizon = Some(HorizonProfile::new("test", vec![[0.0, 25.0], [180.0, 25.0]]).unwrap());
    let blocked = run(&p, &w);
    assert!(blocked.annual.ac_kwh < base.annual.ac_kwh * 0.8, "{} vs {}", blocked.annual.ac_kwh, base.annual.ac_kwh);
    // An array's own horizon takes precedence over the site horizon.
    let mut own = project(lat, lon);
    own.arrays[0].site_shade = Some(solarcraft_model::horizon::SiteShade::Horizon { elevation_deg: vec![25.0; 360] });
    let own = run(&own, &w);
    assert_eq!(own.annual.ac_kwh.to_bits(), blocked.annual.ac_kwh.to_bits());
    p.arrays[0].site_shade = Some(solarcraft_model::horizon::SiteShade::Uniform { loss: 0.0 });
    assert_eq!(run(&p, &w).annual.ac_kwh.to_bits(), base.annual.ac_kwh.to_bits());
    // Invalid profiles are rejected by validation before simulating.
    let mut bad = project(lat, lon);
    bad.site.horizon = Some(HorizonProfile { source: "x".into(), points: vec![[10.0, 5.0], [5.0, 5.0]] });
    assert!(simulate(&bad, &w, "h", None, |_| true).unwrap_err().0.contains("SITE_HORIZON_INVALID"));
}

#[test]
fn dst_rule_maps_civil_time_load_profiles_onto_standard_time() {
    use solarcraft_model::plant::{LoadProfile, SyntheticProfile};
    let (lat, lon) = (52.52, 13.405);
    let w = synthetic(lat, lon);
    let mut p = project(lat, lon);
    p.loads.profile = LoadProfile::Synthetic { profile: SyntheticProfile::Office };
    let none = run(&p, &w);
    p.site.dst = DstRule::Eu;
    let eu = run(&p, &w);
    let (start, end) = solarcraft_engine::calendar::dst_period(DstRule::Eu, 1.0).unwrap();
    let (mut shifted, mut same) = (0, 0);
    for k in 0..8760usize {
        let local = i64::from(none.local_hour[k]);
        if (start..end).contains(&local) {
            assert_eq!(eu.flows.load[k], none.flows.load[(k + 1) % 8760], "hour {k}");
            shifted += 1;
        } else {
            assert_eq!(eu.flows.load[k], none.flows.load[k], "hour {k}");
            same += 1;
        }
    }
    assert!(shifted > 4000 && same > 3000, "{shifted} {same}");
    // The PV side runs in standard time and is unaffected.
    assert_eq!(eu.annual.ac_kwh.to_bits(), none.annual.ac_kwh.to_bits());
}

#[test]
fn dst_rule_moves_time_of_use_windows_with_the_civil_clock() {
    use solarcraft_model::plant::{LoadProfile, SyntheticProfile, TouPeriod};
    let (lat, lon) = (52.52, 13.405);
    let w = synthetic(lat, lon);
    let mut p = project(lat, lon);
    p.loads.profile = LoadProfile::Synthetic { profile: SyntheticProfile::Flat };
    p.tariff.tou = vec![TouPeriod { name: "peak".into(), price: 0.60, start_hour: 20, end_hour: 22, weekdays: true, weekends: true, months: vec![] }];
    let bill = |p: &Project| run(p, &w).finance.unwrap().bill_with;
    let none = bill(&p);
    p.site.dst = DstRule::Eu;
    let eu = bill(&p);
    // The civil 20:00–22:00 window sits one standard hour earlier in summer, when the evening sun still covers part of the load.
    assert!((eu.total - none.total).abs() > 1.0, "{} vs {}", eu.total, none.total);
    assert!(eu.import_kwh != none.import_kwh || eu.energy != none.energy);
}
