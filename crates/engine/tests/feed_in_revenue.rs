// SPDX-License-Identifier: GPL-3.0-or-later
//! ECO-001: feed-in revenue against hand calculations, to the cent.
use solarcraft_engine::{finance::bill, simulate};
use solarcraft_model::plant::{CatalogTierRate, ExportCompensation, FeedIn, LoadProfile, SyntheticProfile, Tariff};
use solarcraft_model::Project;
use solarcraft_pv::{irradiance as irr, spa};
use solarcraft_weather::{Hour, Provenance, Weather};

fn cents(x: f64) -> i64 { (x * 100.0).round() as i64 }

fn synthetic(lat: f64, lon: f64) -> Weather {
    let obs = spa::Observer::new(lat, lon, 0.0);
    let start = solarcraft_pv::days_from_civil(2025, 1, 1) * 86400;
    let hours = (0..8760).map(|h| {
        let t = start + h * 3600 + 1800;
        let sp = spa::solar_position(t as f64, &obs, 69.0);
        let ghi = irr::clearsky_haurwitz(sp.apparent_zenith) * if h % 7 == 0 { 0.3 } else { 1.0 };
        let (dni, dhi) = irr::erbs(ghi, sp.apparent_zenith, irr::dni_extra(solarcraft_pv::day_of_year_utc(t as f64) as f64, 1366.1));
        Hour { unix_mid: t, unix_start: None, ghi, dni, dhi, temp_air: 15.0, wind: 2.0, pressure: 101325.0 }
    }).collect();
    Weather { latitude: lat, longitude: lon, elevation: 0.0, horizon_applied: false, provenance: Provenance { provider: "synthetic".into(), dataset: "Haurwitz".into(), url: String::new(), retrieved_unix: 0, licence: "test".into(), notes: vec![] }, hours }
}

/// 4.2 kWh exported at noon of every day, 1.0 kWh imported at 20:00.
fn flows() -> (Vec<f32>, Vec<f32>, Vec<u32>) {
    let hours: Vec<u32> = (0..8760).collect();
    let export = hours.iter().map(|h| if h % 24 == 12 { 4200.0 } else { 0.0 }).collect();
    let import = hours.iter().map(|h| if h % 24 == 20 { 1000.0 } else { 0.0 }).collect();
    (import, export, hours)
}

fn fixed(price: f64) -> Tariff {
    let mut t = Project::new("t", "t", 48.0, 11.0).tariff;
    t.import_price = 0.30;
    t.fixed_per_month = 0.0;
    t.export = ExportCompensation::Fixed { price };
    t
}

#[test]
fn fixed_feed_in_price_bills_every_exported_kwh_to_the_cent() {
    let (import, export, hours) = flows();
    let b = bill(&fixed(0.0811), &import, &export, &hours);
    // 365 × 4.2 = 1533 kWh × 0.0811 = 124.3263; 365 kWh × 0.30 = 109.50.
    assert_eq!((cents(b.export_kwh), cents(b.export_credit)), (153_300, 12_433));
    assert_eq!((cents(b.energy), cents(b.total)), (10_950, 10_950 - 12_433));
}

#[test]
fn catalog_feed_in_tiers_follow_the_installed_kwp() {
    let (import, export, hours) = flows();
    // Bands from 0, 10 and 40 kWp at 8.11, 7.03 and 5.74 ct/kWh.
    let tiers = vec![[0.0, 0.0, 0.0811], [10.0, 0.0, 0.0703], [40.0, 0.0, 0.0574]];
    let tariff = |zoning: bool| Tariff { catalog_export_rate: Some(CatalogTierRate { tiers: tiers.clone(), zoning, applied_rate: 0.0811, unit_scale: 1.0 }), ..fixed(0.0811) };
    let credit = |zoning: bool, kwp: f64| cents(bill(&tariff(zoning).for_run(4000.0, kwp), &import, &export, &hours).export_credit);
    // Band rate: 1533 × 0.0811 = 124.33, × 0.0703 = 107.77, × 0.0574 = 87.99.
    assert_eq!([credit(false, 8.0), credit(false, 25.0), credit(false, 60.0)], [12_433, 10_777, 8_799]);
    // Zoned blend at 25 kWp: (10 × 0.0811 + 15 × 0.0703) / 25 = 0.07462 → 114.39.
    // At 60 kWp: (10 × 0.0811 + 30 × 0.0703 + 20 × 0.0574) / 60 = 0.0678 → 103.94.
    assert_eq!([credit(true, 8.0), credit(true, 25.0), credit(true, 60.0)], [12_433, 11_439, 10_394]);
    // A price edited away from the catalog value wins over the bands.
    let mut edited = tariff(false);
    edited.export = ExportCompensation::Fixed { price: 0.05 };
    assert_eq!(cents(bill(&edited.for_run(4000.0, 25.0), &import, &export, &hours).export_credit), 7_665);
}

#[test]
fn surplus_and_full_feed_in_revenue_match_the_metered_energy() {
    let (lat, lon) = (48.14, 11.58);
    let w = synthetic(lat, lon);
    let run = |feed_in: FeedIn| {
        let mut p = Project::new("t", "t", lat, lon);
        p.set_by_pointer("/arrays/0/target_kwp", serde_json::json!(8.0)).unwrap();
        p.weather = Some(solarcraft_model::WeatherRef { hash: "h".into(), provider: "synthetic".into(), summary: String::new() });
        p.loads.profile = LoadProfile::Synthetic { profile: SyntheticProfile::Residential };
        p.loads.annual_kwh = 4000.0;
        p.grid.feed_in = feed_in;
        p.tariff = fixed(0.0811);
        p.tariff.export_escalation_pct = 0.0;
        simulate(&p, &w, "h", None, |_| true).unwrap()
    };
    let surplus = run(FeedIn::Surplus);
    let full = run(FeedIn::Full);
    let (fs, ff) = (surplus.finance.as_ref().unwrap(), full.finance.as_ref().unwrap());
    for f in [fs, ff] {
        assert_eq!(cents(f.bill_with.export_credit), cents(f.bill_with.export_kwh * 0.0811));
        assert_eq!(cents(f.years[1].export_revenue), cents(f.bill_with.export_credit));
    }
    let night = |r: &solarcraft_engine::SimResult| r.energy_ledger.iter().find(|s| s.key == "night").map_or(0.0, |s| s.delta);
    // Full feed-in sells the gross output and buys the whole load plus the inverters' night draw
    // (`ac_kwh` is net of that draw).
    let draw = -night(&full);
    assert!(draw > 0.0);
    assert_eq!(cents(ff.bill_with.export_kwh), cents(full.annual.ac_kwh + draw));
    assert_eq!(cents(ff.bill_with.import_kwh), cents(ff.bill_without.import_kwh + draw));
    assert_eq!(cents(ff.bill_with.energy), cents(ff.bill_without.energy + draw * 0.30));
    // Surplus feed-in sells only what the load does not use; the rest saves 0.30 per kWh.
    let used = surplus.annual.ac_kwh - fs.bill_with.export_kwh;
    assert!(used > 100.0 && fs.bill_with.export_kwh < ff.bill_with.export_kwh);
    assert_eq!(cents(fs.bill_without.import_kwh - fs.bill_with.import_kwh), cents(used), "self use");
    assert_eq!(cents(fs.bill_without.energy - fs.bill_with.energy), cents(used * 0.30));
}
