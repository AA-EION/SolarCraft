// SPDX-License-Identifier: GPL-3.0-or-later
//! Off-grid sizing sweep on small synthetic fixtures (clear-sky weather, flat load).
use solarcraft_engine::sizing::{offgrid_sizing, OffgridSizing, OffgridSpec};
use solarcraft_model::equipment::{BatteryInverterSpec, BatterySpec, GeneratorSpec, Provenance};
use solarcraft_model::plant::{BatteryModel, Coupling, EnergyUse, GridService, LoadProfile, Storage, SyntheticProfile};
use solarcraft_model::workflow::SystemType;
use solarcraft_model::Project;
use solarcraft_pv::{irradiance as irr, spa};
use solarcraft_weather::{Hour, Provenance as WeatherProvenance, Weather};

fn synthetic(lat: f64, lon: f64) -> Weather {
    let obs = spa::Observer::new(lat, lon, 0.0);
    let start = solarcraft_pv::days_from_civil(2025, 1, 1) * 86400;
    let hours = (0..8760).map(|h| {
        let t = start + h * 3600 + 1800;
        let sp = spa::solar_position(t as f64, &obs, 69.0);
        let ghi = irr::clearsky_haurwitz(sp.apparent_zenith) * if h % 5 == 0 { 0.25 } else { 1.0 };
        let (dni, dhi) = irr::erbs(ghi, sp.apparent_zenith, irr::dni_extra(solarcraft_pv::day_of_year_utc(t as f64) as f64, 1366.1));
        Hour { unix_mid: t, unix_start: None, ghi, dni, dhi, temp_air: 22.0, wind: 2.0, pressure: 101325.0 }
    }).collect();
    Weather { latitude: lat, longitude: lon, elevation: 0.0, horizon_applied: false, provenance: WeatherProvenance { provider: "synthetic".into(), dataset: "Haurwitz".into(), url: String::new(), retrieved_unix: 0, licence: "test".into(), notes: vec![] }, hours }
}

fn island(lat: f64, lon: f64, annual_kwh: f64, generator: bool) -> Project {
    let mut p = Project::new("sizing", "Sizing", lat, lon);
    p.set_by_pointer("/arrays/0/target_kwp", serde_json::json!(4.0)).unwrap();
    p.weather = Some(solarcraft_model::WeatherRef { hash: "h".into(), provider: "synthetic".into(), summary: String::new() });
    p.workflow.system = if generator { SystemType::OffGridGenerator } else { SystemType::OffGrid };
    p.loads.profile = LoadProfile::Synthetic { profile: SyntheticProfile::Flat };
    p.loads.annual_kwh = annual_kwh;
    let battery = BatterySpec::generic_lfp(10.0);
    let battery_id = battery.id.clone();
    p.library.batteries.push(battery);
    let mut inverter = BatteryInverterSpec::generic(8.0);
    inverter.id = "ac".into();
    p.library.battery_inverters.push(inverter);
    let mut generator_id = None;
    if generator {
        p.library.generators.push(GeneratorSpec { id: "gen".into(), manufacturer: "Fixture".into(), model: "gen".into(), provenance: Provenance::User, catalog_ref: None,
            rated_va: 3000.0, max_va: 3000.0, phases: 1, voltage_v: 230.0, fuel_curve: vec![[0.0, 0.3], [1.0, 1.2]], fuel_unit: "L".into(), datasheet_ref: String::new() });
        generator_id = Some("gen".to_string());
        p.island_plan = Some(solarcraft_model::demand::IslandPlan { minimum_generator_pct: 0.0, minimum_run_hours: 0, charge_battery: false, start_soc_pct: 0.0, stop_soc_pct: 0.0,
            fuel_price: 1.0, fuel_escalation_pct: 0.0, generator_investment: 3000.0, generator_replacement_year: 0, generator_replacement_cost: 0.0,
            estimate_replacements: false, reference_fuel_per_kwh: None, extras: None });
    }
    p.storage = Some(Storage {
        battery_id, units: 1, coupling: Coupling::AcCoupled { battery_inverter_id: "ac".into() }, model: BatteryModel::Simple,
        soc_min_pct: 10.0, soc_max_pct: 100.0, initial_soc_pct: 50.0, backup_reserve_pct: 0.0, grid_services_pct: 0.0,
        charge_priority: vec![EnergyUse::Backup, EnergyUse::SelfConsumption, EnergyUse::GridServices],
        grid_charge_backup: false, grid_service: GridService::None, outages: vec![], generator_id,
        timed_charge: None, timed_discharge: None, strategy: Default::default(),
    });
    p
}

fn smallest_meeting(r: &OffgridSizing) -> Option<usize> {
    let mut best: Option<usize> = None;
    for (i, c) in r.candidates.iter().enumerate() {
        if c.lolp <= r.target_lolp && best.is_none_or(|b| c.investment < r.candidates[b].investment - 1e-9) { best = Some(i); }
    }
    best
}

fn check(p: &Project, w: &Weather, spec: &OffgridSpec) -> OffgridSizing {
    let r = offgrid_sizing(p, w, "h", None, &[], spec, |_| true).unwrap();
    for c in &r.candidates {
        println!("pv {:>4} kWh {:>4} gen {:?}: autonomy {:6.2} % lolp {:.4} gen {} h cost {:.0}", c.pv_kwp, c.battery_kwh, c.generator_kva, c.autonomy_pct, c.lolp, c.generator_hours, c.lifetime_cost);
    }
    assert_eq!(r.recommended, smallest_meeting(&r));
    assert_eq!(r.candidates.len(), spec.pv_kwp.len() * spec.battery_kwh.len() * spec.generator_kva.len().max(1));
    // The recommendation is the smallest design that meets the target: every cheaper candidate fails it.
    if let Some(i) = r.recommended {
        let chosen = &r.candidates[i];
        assert!(chosen.meets_target && chosen.lolp <= spec.target_lolp);
        assert!(r.candidates.iter().filter(|c| c.investment < chosen.investment - 1e-9).all(|c| !c.meets_target));
    }
    r
}

#[test]
fn recommendation_is_the_smallest_design_meeting_the_target_on_three_fixtures() {
    let fixtures = [
        (4.7, -74.0, 3000.0, false, OffgridSpec { pv_kwp: vec![2.0, 4.0, 6.0], battery_kwh: vec![5.0, 10.0, 20.0], generator_kva: vec![], target_lolp: 0.05 }),
        (-1.3, 36.8, 5000.0, false, OffgridSpec { pv_kwp: vec![1.5, 3.0, 5.0], battery_kwh: vec![4.0, 8.0, 16.0], generator_kva: vec![], target_lolp: 0.02 }),
        (10.5, -66.9, 3500.0, true, OffgridSpec { pv_kwp: vec![2.0, 5.0], battery_kwh: vec![5.0, 15.0], generator_kva: vec![1.5, 3.0], target_lolp: 0.05 }),
    ];
    for (lat, lon, kwh, generator, spec) in fixtures {
        let r = check(&island(lat, lon, kwh, generator), &synthetic(lat, lon), &spec);
        assert!(r.recommended.is_some(), "fixture ({lat}, {lon}) should have a feasible design: {:?}", r.notes);
        let i = r.recommended.unwrap();
        println!("recommended ({lat}, {lon}): {:?}", r.candidates[i]);
        // The target actually discriminates: some candidates fail it.
        assert!(r.candidates.iter().any(|c| !c.meets_target) && i > 0, "fixture ({lat}, {lon}): the target should discriminate");
        if generator { assert!(r.candidates.iter().any(|c| c.generator_hours > 0)); }
        // More battery and PV never reduce autonomy by much for the same generator.
        let first = &r.candidates[0];
        let last = r.candidates.iter().rev().find(|c| c.generator_kva == first.generator_kva).unwrap();
        assert!(last.lolp <= first.lolp + 1e-9);
    }
}

#[test]
fn unreachable_target_gives_no_recommendation_and_the_sweep_is_deterministic() {
    let (lat, lon) = (52.5, 13.4);
    let spec = OffgridSpec { pv_kwp: vec![1.0, 2.0], battery_kwh: vec![2.0, 4.0], generator_kva: vec![], target_lolp: 0.001 };
    let p = island(lat, lon, 6000.0, false);
    let w = synthetic(lat, lon);
    let a = check(&p, &w, &spec);
    assert!(a.recommended.is_none() && a.cheapest_lifetime.is_none() && !a.notes.is_empty());
    let b = offgrid_sizing(&p, &w, "h", None, &[], &spec, |_| true).unwrap();
    assert_eq!(serde_json::to_string(&a).unwrap(), serde_json::to_string(&b).unwrap());
}

#[test]
fn invalid_requests_are_rejected() {
    let w = synthetic(4.7, -74.0);
    let spec = OffgridSpec { pv_kwp: vec![2.0], battery_kwh: vec![5.0], generator_kva: vec![], target_lolp: 0.1 };
    let mut grid = island(4.7, -74.0, 3000.0, false);
    grid.workflow.system = SystemType::GridConsumption;
    assert!(offgrid_sizing(&grid, &w, "h", None, &[], &spec, |_| true).unwrap_err().0.contains("off-grid"));
    let bad = OffgridSpec { pv_kwp: vec![], ..spec.clone() };
    assert!(offgrid_sizing(&island(4.7, -74.0, 3000.0, false), &w, "h", None, &[], &bad, |_| true).is_err());
    let with_gen = OffgridSpec { generator_kva: vec![2.0], ..spec.clone() };
    assert!(offgrid_sizing(&island(4.7, -74.0, 3000.0, false), &w, "h", None, &[], &with_gen, |_| true).unwrap_err().0.contains("off_grid_generator"));
    assert_eq!(offgrid_sizing(&island(4.7, -74.0, 3000.0, false), &w, "h", None, &[], &spec, |_| false).unwrap_err().0, "cancelled");
}
