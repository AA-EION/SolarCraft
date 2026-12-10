// SPDX-License-Identifier: GPL-3.0-or-later
//! Default results of a project with a battery, a household load and an economics block are
//! frozen bit for bit. The sub-hourly, lifetime and snow options (SIM-011, SIM-013, SIM-014)
//! are off by default and must not change any of these numbers or the inputs hash.
use solarcraft_engine::simulate;
use solarcraft_model::equipment::{BatteryInverterSpec, BatterySpec};
use solarcraft_model::plant::{BatteryModel, Coupling, EnergyUse, GridService, LoadProfile, Storage, SyntheticProfile};
use solarcraft_model::Project;
use solarcraft_pv::{irradiance as irr, spa};
use solarcraft_weather::{Hour, Provenance, Weather};

pub fn synthetic(lat: f64, lon: f64) -> Weather {
    let obs = spa::Observer::new(lat, lon, 0.0);
    let start = solarcraft_pv::days_from_civil(2025, 1, 1) * 86400;
    let hours = (0..8760).map(|h| {
        let t = start + h * 3600 + 1800;
        let sp = spa::solar_position(t as f64, &obs, 69.0);
        let ghi = irr::clearsky_haurwitz(sp.apparent_zenith) * if h % 7 == 0 { 0.3 } else { 1.0 };
        let (dni, dhi) = irr::erbs(ghi, sp.apparent_zenith, irr::dni_extra(solarcraft_pv::day_of_year_utc(t as f64) as f64, 1366.1));
        Hour { unix_mid: t, unix_start: None, ghi, dni, dhi, temp_air: 5.0 + 12.0 * ((h as f64 / 24.0 - 100.0) * std::f64::consts::TAU / 365.0).sin() + 3.0 * ((h as f64 / 24.0 - 15.0) * std::f64::consts::TAU / 24.0).sin(), wind: 2.0, pressure: 101325.0 }
    }).collect();
    Weather { latitude: lat, longitude: lon, elevation: 0.0, horizon_applied: false, provenance: Provenance { provider: "synthetic".into(), dataset: "Haurwitz".into(), url: String::new(), retrieved_unix: 0, licence: "test".into(), notes: vec![] }, hours }
}

pub fn project_with_battery() -> Project {
    let mut p = Project::new("freeze", "Freeze", 47.0, 8.0);
    p.set_by_pointer("/arrays/0/target_kwp", serde_json::json!(6.0)).unwrap();
    p.weather = Some(solarcraft_model::WeatherRef { hash: "h".into(), provider: "synthetic".into(), summary: String::new() });
    let battery = BatterySpec::generic_lfp(8.0);
    let id = battery.id.clone();
    p.library.batteries.push(battery);
    let mut inverter = BatteryInverterSpec::generic(4.0);
    inverter.id = "ac".into();
    p.library.battery_inverters.push(inverter);
    p.storage = Some(Storage {
        battery_id: id, units: 1, coupling: Coupling::AcCoupled { battery_inverter_id: "ac".into() }, model: BatteryModel::Simple,
        soc_min_pct: 5.0, soc_max_pct: 100.0, initial_soc_pct: 50.0, backup_reserve_pct: 0.0, grid_services_pct: 0.0,
        charge_priority: vec![EnergyUse::Backup, EnergyUse::SelfConsumption, EnergyUse::GridServices],
        grid_charge_backup: false, grid_service: GridService::None, outages: vec![], generator_id: None,
        timed_charge: None, timed_discharge: None, strategy: Default::default(),
    });
    p.loads.profile = LoadProfile::Synthetic { profile: SyntheticProfile::Residential };
    p.loads.annual_kwh = 4200.0;
    p
}

fn snapshot(p: &Project) -> Vec<u64> {
    let r = simulate(p, &synthetic(47.0, 8.0), "h", None, |_| true).unwrap();
    let mut v = vec![r.annual.ac_kwh, r.annual.poa_kwh_m2, r.annual.ghi_kwh_m2, r.annual.specific_yield_kwh_kwp, r.annual.performance_ratio];
    for m in &r.monthly { v.extend([m.ghi_kwh_m2, m.poa_kwh_m2, m.dc_kwh, m.ac_kwh]); }
    let b = &r.balance;
    v.extend([b.pv_ac_kwh, b.load_served_kwh, b.pv_to_load_kwh, b.battery_to_load_kwh, b.import_kwh, b.export_kwh, b.self_consumption_rate, b.autarky, b.battery_full_cycles]);
    for s in r.energy_ledger.iter().chain(&r.irradiance_ledger) { v.push(s.value); }
    let f = r.finance.as_ref().unwrap();
    v.extend([f.npv, f.lcoe_per_kwh, f.years[1].cash_flow, f.years[10].cash_flow, f.years.last().unwrap().cash_flow, f.years.last().unwrap().cumulative]);
    v.iter().map(|x| x.to_bits()).collect()
}

#[test]
fn default_project_results_are_frozen() {
    let p = project_with_battery();
    let json = serde_json::to_string(&p).unwrap();
    for key in ["sub_hourly", "lifetime", "snow"] { assert!(!json.contains(key), "{key} must not be serialised when unused"); }
    let got = snapshot(&p);
    if std::env::var("PRINT_BASELINE").is_ok() { println!("BASELINE {got:?}"); println!("HASH {}", solarcraft_engine::inputs_hash(&p, "h")); }
    assert_eq!(got, BASELINE);
    assert_eq!(solarcraft_engine::inputs_hash(&p, "h"), INPUTS_HASH);
}

/// Recorded before the sub-hourly, lifetime and snow options existed.
const BASELINE: [u64; 92] = [4667189393093244934, 4656937563101984249, 4655162062707789744, 4655667315716087611, 4605764487149716596, 4632842542069857450, 4637888794921739963, 4649066362393231319, 4648820836110277658, 4635184446488760676, 4639135774252989431, 4650118795923531009, 4649834843076076750, 4638913311372802548, 4641023625500091443, 4652335142370338392, 4652050593185607355, 4640510021308597794, 4641588074233142077, 4652546863322893892, 4652328794703137596, 4642118576939858063, 4642122177064496287, 4652773988349552385, 4652555064294544538, 4642473136561398522, 4641909842302754361, 4652565894767063609, 4652360130716398537, 4642436446896598666, 4642151442794557625, 4652682622414583808, 4652471381888956145, 4641246587063062931, 4641969930429139643, 4652618614149138533, 4652412683538936736, 4639383964460264541, 4641160852668879086, 4652239370082255881, 4651881615343085803, 4636841961596028951, 4640199966189375730, 4651299649585933767, 4650967065421892799, 4633660027079300561, 4638418080972624109, 4649298329778642747, 4649047025053953726, 4631532932111650783, 4636956039106101759, 4648405727597231511, 4648189036958052882, 4667191777933965593, 4661339963537752060, 4655792939965459328, 4656948748022528896, 4641735644243766056, 4663851730448781762, 4600922188499916010, 4606727467824667754, 4643753927459039228, 4667969704021236784, 4667967941971098562, 4667676989126440132, 4667676989126437411, 4667676989126434767, 4667676989126434767, 4667612475378455050, 4667548606767955115, 4667453761881362749, 4667453761881362749, 4667453761881362749, 4667225874459279477, 4667221758655601266, 4667219373814880620, 4667189393093244934, 4667189393093244934, 4667189393093244934, 4655162062707789744, 4656937563101984249, 4656937563101984249, 4656937563101984249, 4656806690018749824, 4656707834338605670, 4656707834338605670, 4667032781436308338, 4592153553644580115, 4654740884631041065, 4655363003209899048, 4658642854282506664, 4671663235269085631];
const INPUTS_HASH: &str = "f6f1b7bb4dfa813edb0f2336ed8b193f3a9efbd83fdba25a1c5e2abef0afe3e8";
