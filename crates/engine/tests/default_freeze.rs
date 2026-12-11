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

/// Recorded before the sub-hourly, lifetime and snow options existed;
/// re-recorded when the CEC module fit adopted SAM's temperature-equation constant (annual AC −0.005 to −0.008 %).
const BASELINE: [u64; 92] = [4667189097104768000, 4656937563101984249, 4655162062707789744, 4655666921025315956, 4605764110486555892, 4632842542069857450, 4637888794921739963, 4649066336350765153, 4648820811390531879, 4635184446488760676, 4639135774252989431, 4650118696319631771, 4649834748180798140, 4638913311372802548, 4641023625500091443, 4652334990446940907, 4652050362297737039, 4640510021308597794, 4641588074233142077, 4652546596599719381, 4652328605897351239, 4642118576939858063, 4642122177064496287, 4652773626537983696, 4652554739280201273, 4642473136561398522, 4641909842302754361, 4652565494227694604, 4652359747432586851, 4642436446896598666, 4642151442794557625, 4652682179828448576, 4652470958346738977, 4641246587063062931, 4641969930429139643, 4652618205331964242, 4652412306676630640, 4639383964460264541, 4641160852668879086, 4652239081611135895, 4651881099477653680, 4636841961596028951, 4640199966189375730, 4651299312775343175, 4650966743509940068, 4633660027079300561, 4638418080972624109, 4649298199763150551, 4649046900652793060, 4631532932111650783, 4636956039106101759, 4648405698056145138, 4648189008840791357, 4667191481945488653, 4661339963537752060, 4655792901226782606, 4656948766959068460, 4641735651135705964, 4663851137208546335, 4600922550134387078, 4606727467402585883, 4643753947737123931, 4667969704021236784, 4667967824778520731, 4667676648350233936, 4667676648350231290, 4667676648350228555, 4667676648350228555, 4667612138010010902, 4667548272773195420, 4667453432896524429, 4667453432896524429, 4667453432896524429, 4667225558427984165, 4667221461179745084, 4667219076339024437, 4667189097104768000, 4667189097104768000, 4667189097104768000, 4655162062707789744, 4656937563101984249, 4656937563101984249, 4656937563101984249, 4656806690018749824, 4656707834338605670, 4656707834338605670, 4667032468798530690, 4592153925207814009, 4654740694535655459, 4655362819800752477, 4658642766149395849, 4671663006400357809];
const INPUTS_HASH: &str = "6bcb116e3b8c38fb34f7d9a163d2b54b4336ca30433aa9afc06f1fa07e092a64";
