// SPDX-License-Identifier: GPL-3.0-or-later
use serde_json::{json, Value};
use solarcraft_app as app;

fn call(method: &str, args: Value) -> Result<Value, String> {
    app::api::dispatch(method, &args, &mut |_| true).map_err(|e| format!("{}: {}", e.code, e.message))
}

#[test]
fn offgrid_sizing_sweeps_the_island_through_the_json_api() {
    let file = std::env::temp_dir().join(format!("sc-sizing-{}.solarcraft", std::process::id()));
    let _ = std::fs::remove_file(&file);
    call("create_project", json!({"file":file, "name":"Sizing", "latitude":4.71, "longitude":-74.07, "target_kwp":4})).unwrap();
    call("use_demo_weather", json!({"file":file})).unwrap();
    let ids = call("add_generic_storage_equipment", json!({"file":file})).unwrap()["ids"].clone();
    call("set_section", json!({"file":file,"section":"loads","value":{"profile":{"kind":"synthetic","profile":"flat"},"annual_kwh":3000,"critical_fraction":0.2}})).unwrap();
    // A grid project is refused.
    assert!(call("offgrid_sizing", json!({"file":file,"pv_kwp":[3],"battery_kwh":[5]})).unwrap_err().contains("off-grid"));
    call("workflow_set", json!({"file":file, "value":{"system":"off_grid","tools":"both"}})).unwrap();
    call("set_section", json!({"file":file,"section":"storage","value":{
        "battery_id":ids[1], "units":1, "coupling":{"kind":"ac_coupled", "battery_inverter_id":ids[2]},
        "model":"simple", "soc_min_pct":10, "soc_max_pct":95, "initial_soc_pct":50,
        "backup_reserve_pct":0, "grid_services_pct":0, "charge_priority":["backup","self_consumption","grid_services"],
        "grid_charge_backup":false, "grid_service":{"kind":"none"}, "outages":[]
    }})).unwrap();
    let r = call("offgrid_sizing", json!({"file":file,"pv_kwp":[2,4],"battery_kwh":[5,10],"target_lolp":0.5})).unwrap();
    assert_eq!(r["candidates"].as_array().unwrap().len(), 4);
    let i = r["recommended"].as_u64().expect("a recommendation") as usize;
    let chosen = &r["candidates"][i];
    assert_eq!(chosen["meets_target"], true);
    assert!(r["candidates"].as_array().unwrap().iter().all(|c| c["meets_target"] == false || c["investment"].as_f64() >= chosen["investment"].as_f64()));
    // Sweeping does not change the stored project.
    assert_eq!(app::get_project(&file).unwrap().library.batteries.iter().filter(|b| b.id.ends_with("-sweep")).count(), 0);
    assert!(call("offgrid_sizing", json!({"file":file,"pv_kwp":"x","battery_kwh":[5]})).unwrap_err().contains("INVALID_ARGUMENT"));
    assert!(call("offgrid_sizing", json!({"file":file,"pv_kwp":[3],"battery_kwh":[5],"target_lolp":2})).unwrap_err().contains("INVALID_ARGUMENT"));
    let _ = std::fs::remove_file(&file);
}
