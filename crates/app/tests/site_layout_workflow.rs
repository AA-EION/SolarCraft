// SPDX-License-Identifier: GPL-3.0-or-later
//! Site and layout services through the JSON API: DEM terrain and terrain horizon, coordinate entry, OSM
//! footprints, manual module and roof-outline editing, automatic cable routing, dimensioned DXF sheet,
//! plan-image tracing and the optional sub-hourly shading step.
use serde_json::{json, Value};
use solarcraft_app::api::invoke_json;

fn call(m: &str, p: Value) -> Value { serde_json::from_str(&invoke_json(&json!({"method": m, "params": p}).to_string(), &mut |_| true)).unwrap() }
fn ok(m: &str, p: Value) -> Value { let r = call(m, p); assert_eq!(r["ok"], json!(true), "{m}: {r}"); r["result"].clone() }

fn project(name: &str, lat: f64, lon: f64) -> (std::path::PathBuf, String) {
    let dir = std::env::temp_dir().join(format!("sc-site-{name}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let f = dir.join("p.solarcraft");
    let _ = std::fs::remove_file(&f);
    let fs = f.to_str().unwrap().to_string();
    ok("create_project", json!({"file": fs, "name": name, "latitude": lat, "longitude": lon}));
    (dir, fs)
}

/// 61 x 61 DEM, 25 m cells, UTM zone 32 around Zuerich: a plain at 400 m with a ridge 600 m east rising to 520 m.
fn write_dem(dir: &std::path::Path, lat: f64, lon: f64) -> std::path::PathBuf {
    let u = solarcraft_scene::geo::to_utm(lat, lon, None);
    let (x0, y0) = ((u.easting - 750.0).round(), (u.northing - 750.0).round());
    let mut s = format!("ncols 61\nnrows 61\nxllcorner {x0}\nyllcorner {y0}\ncellsize 25\nNODATA_value -9999\n");
    for _row in 0..61 {
        for col in 0..61 {
            let east = x0 + col as f64 * 25.0 + 12.5 - u.easting;
            let z = 400.0 + if (580.0..680.0).contains(&east) { 120.0 } else { 0.0 } + 0.0 * east;
            s += &format!("{z} ");
        }
        s += "\n";
    }
    let path = dir.join("site.asc");
    std::fs::write(&path, s).unwrap();
    path
}

#[test]
fn dem_terrain_site_elevation_and_horizon() {
    let (lat, lon) = (47.3769, 8.5417);
    let (dir, fs) = project("dem", lat, lon);
    // The ridge lies east of the site only within a 1 km DEM; extent 500 m cannot hold it, the horizon from the file can.
    let dem = write_dem(&dir, lat, lon);
    let r = ok("scene_import_dem", json!({"file": fs, "source": dem.to_str().unwrap(), "extent_m": 400.0, "cell_m": 20.0}));
    assert_eq!((r["nx"].as_u64(), r["ny"].as_u64()), (Some(41), Some(41)));
    assert!((r["site_elevation_m"].as_f64().unwrap() - 400.0).abs() < 1e-9, "{r}");
    assert!(r["notes"].as_array().unwrap().iter().any(|n| n.as_str().unwrap().contains("UTM")), "{r}");
    let scene = ok("scene_get", json!({"file": fs}));
    let ter = scene["scene"]["objects"].as_array().unwrap().iter().find(|o| o["kind"]["type"] == "terrain").unwrap();
    assert_eq!(ter["properties"]["dem:source"], json!("site.asc"));
    assert_eq!(scene["scene"]["georef"]["elevation"].as_f64(), Some(400.0));
    assert_eq!(ok("get_project", json!({"file": fs}))["site"]["elevation"]["value"].as_f64(), Some(400.0), "site elevation follows the terrain");
    // Re-import replaces the same object; undo goes back to a scene without terrain.
    let again = ok("scene_import_dem", json!({"file": fs, "source": dem.to_str().unwrap(), "extent_m": 300.0, "cell_m": 30.0}));
    assert_eq!(again["terrain"], r["terrain"]);
    ok("undo", json!({"file": fs}));
    // Horizon: from the scene terrain it sees nothing (flat, ridge beyond the extent); from the DEM file the ridge east shows.
    let flat = ok("terrain_horizon", json!({"file": fs, "apply": false}));
    assert_eq!(flat["horizon"]["max_elevation_deg"].as_f64(), Some(0.0), "{flat}");
    assert_eq!(flat["applied"], json!(false));
    let h = ok("terrain_horizon", json!({"file": fs, "source": dem.to_str().unwrap(), "max_distance_m": 800.0, "step_deg": 2, "eye_height_m": 1.0}));
    let pts = h["horizon"]["points"].as_array().unwrap();
    assert_eq!(pts.len(), 180);
    let at = |az: f64| pts.iter().find(|p| p[0].as_f64() == Some(az)).unwrap()[1].as_f64().unwrap();
    // Ridge foot 580 m east, 120 m high, eye 1 m above ground: atan(119 / 580) = 11.6 degrees.
    assert!((at(90.0) - (119.0f64 / 580.0).atan().to_degrees()).abs() < 1.0, "{}", at(90.0));
    assert_eq!(at(270.0), 0.0);
    assert!(at(60.0) > 0.0 && at(120.0) > 0.0 && at(0.0) == 0.0);
    // It is the site horizon now, used by the engine's horizon model.
    let proj = ok("get_project", json!({"file": fs}));
    assert_eq!(proj["site"]["horizon"]["source"], json!("terrain:site.asc"));
    assert_eq!(proj["site"]["horizon"]["points"].as_array().unwrap().len(), 180);
    // Import with the horizon option does both at once.
    let both = ok("scene_import_dem", json!({"file": fs, "source": dem.to_str().unwrap(), "extent_m": 400.0, "cell_m": 20.0, "horizon": {"max_distance_m": 800.0, "step_deg": 5}}));
    assert_eq!(both["horizon"]["points"].as_array().unwrap().len(), 72);
    // XYZ text works too, and errors are explained.
    let xyz = dir.join("pts.xyz");
    let mut t = String::from("x y z\n");
    let u = solarcraft_scene::geo::to_utm(lat, lon, None);
    for j in -10..=10 { for i in -10..=10 { t += &format!("{} {} {}\n", u.easting + i as f64 * 20.0, u.northing + j as f64 * 20.0, 300.0 + 0.05 * i as f64 * 20.0); } }
    std::fs::write(&xyz, t).unwrap();
    let r = ok("scene_import_dem", json!({"file": fs, "source": xyz.to_str().unwrap(), "extent_m": 150.0, "cell_m": 10.0}));
    assert!((r["site_elevation_m"].as_f64().unwrap() - 300.0).abs() < 1e-6);
    assert!(r["relief_m"].as_f64().unwrap() > 14.0 && r["relief_m"].as_f64().unwrap() < 16.0, "{r}");
    let bad = dir.join("bad.asc");
    std::fs::write(&bad, "ncols 2\nnrows 2\n").unwrap();
    assert_eq!(call("scene_import_dem", json!({"file": fs, "source": bad.to_str().unwrap()}))["error"]["code"], json!("DEM_IMPORT"));
}

#[test]
fn coordinate_entry_formats_and_apply() {
    let (_dir, fs) = project("coords", 10.0, 10.0);
    let r = ok("parse_coordinates", json!({"text": "47°22'36.84\"N 8°32'30.12\"E"}));
    assert!((r["latitude"].as_f64().unwrap() - 47.3769).abs() < 1e-5 && (r["longitude"].as_f64().unwrap() - 8.5417).abs() < 1e-5);
    assert_eq!((r["format"].as_str(), r["utm"]["zone"].as_u64(), r["utm"]["hemisphere"].as_str()), (Some("dms"), Some(32), Some("N")));
    let u = ok("parse_coordinates", json!({"text": format!("32T {} {}", r["utm"]["easting"], r["utm"]["northing"])}));
    assert!((u["latitude"].as_f64().unwrap() - 47.3769).abs() < 1e-5 && u["format"] == "utm");
    assert_eq!(call("parse_coordinates", json!({"text": "somewhere"}))["error"]["code"], json!("COORDINATE_PARSE"));
    let a = ok("parse_coordinates", json!({"text": "-33.8688, 151.2093", "file": fs, "apply": true}));
    assert_eq!(a["applied"], json!(true));
    let p = ok("get_project", json!({"file": fs}));
    assert_eq!(p["site"]["latitude"]["value"].as_f64(), Some(-33.8688));
    assert_eq!(p["site"]["longitude"]["value"].as_f64(), Some(151.2093));
}

const OSM: &str = r#"<?xml version="1.0"?><osm version="0.6">
 <node id="1" lat="47.00000" lon="8.00000"/><node id="2" lat="47.00000" lon="8.00030"/><node id="3" lat="47.00018" lon="8.00030"/><node id="4" lat="47.00018" lon="8.00000"/>
 <way id="7"><nd ref="1"/><nd ref="2"/><nd ref="3"/><nd ref="4"/><nd ref="1"/><tag k="building" v="house"/><tag k="building:levels" v="2"/><tag k="roof:shape" v="hipped"/><tag k="roof:angle" v="25"/></way>
</osm>"#;

#[test]
fn osm_footprints_become_buildings_on_the_project_origin() {
    let (dir, fs) = project("osm", 47.0005, 8.0001);
    let f = dir.join("area.osm");
    std::fs::write(&f, OSM).unwrap();
    let r = ok("scene_import", json!({"file": fs, "source": f.to_str().unwrap()}));
    assert_eq!(r["counts"]["objects"], json!(1));
    let b = r["scene"]["objects"][0].clone();
    assert_eq!(b["kind"]["type"], json!("building"));
    assert_eq!(b["kind"]["roof"]["type"], json!("hip"));
    // Placed relative to the project site (47.0005, 8.0001): the building's corner is about 55 m south-west of the origin.
    let fp = b["kind"]["footprint"].as_array().unwrap();
    let xs: Vec<f64> = fp.iter().map(|p| p[0].as_f64().unwrap()).collect();
    assert!(xs.iter().cloned().fold(f64::MAX, f64::min) < 0.0 && (r["notes"].as_array().unwrap().len() < 5));
    assert_eq!(b["source"]["format"], json!("osm"));
    assert!(r["issues"].as_array().unwrap().iter().all(|i| i["severity"] != "error"), "{}", r["issues"]);
    // A modules field takes the roof like on any building.
    let hip_face = r["roof_faces"].as_array().unwrap().first().unwrap()["id"].as_str().unwrap().to_string();
    let added = ok("scene_edit", json!({"file": fs, "edits": [{"op": "add_field", "name": "F", "mount": {"type": "roof", "face": hip_face}}]}));
    let field = added["scene"]["fields"][0]["id"].as_str().unwrap().to_string();
    ok("scene_edit", json!({"file": fs, "edits": [{"op": "place_modules", "field": field}]}));
    assert!(ok("scene_get", json!({"file": fs}))["counts"]["modules"].as_u64().unwrap() > 0);
}

#[test]
fn manual_modules_roof_outline_cables_sheet_and_plan_trace() {
    let (dir, fs) = project("manual", 47.0, 8.0);
    ok("scene_edit", json!({"file": fs, "edits": [
        {"op": "add_object", "name": "Halle", "kind": {"type": "building", "footprint": [[0, 0], [20, 0], [20, 10], [0, 10]], "eave_height": 6.0, "roof": {"type": "flat"}}},
        {"op": "add_object", "name": "Lüfter", "kind": {"type": "block", "center": [10.0, 5.0], "base_z": 6.0, "length": 0.6, "width": 7.0, "height": 1.0}},
        {"op": "add_field", "name": "Dach", "mount": {"type": "roof", "face": "bld-1/roof-0"}},
    ]}));
    // Add modules by hand; the keep-out zone around the duct refuses one, overlaps refuse another; failed transactions leave nothing.
    let r = ok("scene_edit", json!({"file": fs, "edits": [{"op": "add_module", "field": "fld-3", "at": [4.0, 5.0]}, {"op": "add_module", "field": "fld-3", "at": [5.2, 5.0]}]}));
    assert_eq!(r["counts"]["modules"], json!(2));
    let bad = call("scene_edit", json!({"file": fs, "edits": [{"op": "add_module", "field": "fld-3", "at": [4.1, 5.0]}]}));
    assert_eq!(bad["error"]["code"], json!("SCENE_EDIT"));
    assert!(bad["error"]["message"].as_str().unwrap().contains("MODULE_OVERLAP"), "{bad}");
    let bad = call("scene_edit", json!({"file": fs, "edits": [{"op": "add_module", "field": "fld-3", "at": [10.0, 5.0]}]}));
    assert!(bad["error"]["message"].as_str().unwrap().contains("MODULE_KEEPOUT"), "{bad}");
    assert_eq!(ok("scene_get", json!({"file": fs}))["counts"]["modules"], json!(2));
    // Select by rectangle and by id, move one, then undo.
    let sel = ok("scene_select", json!({"file": fs, "rect": [3.0, 4.0, 4.5, 6.0]}));
    assert_eq!(sel["modules"][0]["id"], json!("fld-3/m0000"));
    assert_eq!(sel["count"], json!(1));
    assert_eq!(ok("scene_select", json!({"file": fs, "ids": ["fld-3/m0001"]}))["count"], json!(1));
    ok("scene_edit", json!({"file": fs, "edits": [{"op": "move_module", "field": "fld-3", "module": "fld-3/m0001", "dx": 0.0, "dy": 2.0, "rotate_deg": 90}]}));
    let moved = ok("scene_select", json!({"file": fs, "ids": ["fld-3/m0001"]}));
    assert!((moved["modules"][0]["center"][1].as_f64().unwrap() - 7.0).abs() < 1e-9);
    ok("undo", json!({"file": fs}));
    assert!((ok("scene_select", json!({"file": fs, "ids": ["fld-3/m0001"]}))["modules"][0]["center"][1].as_f64().unwrap() - 5.0).abs() < 1e-9);
    // Roof outline: pull the north-east corner in (modules stay), insert a corner, delete it; a self-crossing outline is refused.
    let r = ok("scene_edit", json!({"file": fs, "edits": [{"op": "move_vertex", "id": "bld-1", "index": 2, "to": [18.0, 10.0]}, {"op": "insert_vertex", "id": "bld-1", "index": 0}]}));
    assert_eq!(r["scene"]["objects"][0]["kind"]["footprint"].as_array().unwrap().len(), 5);
    ok("scene_edit", json!({"file": fs, "edits": [{"op": "delete_vertex", "id": "bld-1", "index": 1}]}));
    let bad = call("scene_edit", json!({"file": fs, "edits": [{"op": "move_vertex", "id": "bld-1", "index": 3, "to": [25.0, 5.0]}]}));
    assert!(bad["error"]["message"].as_str().unwrap_or("").contains("FOOTPRINT"), "{bad}");
    // Automatic cable route from the string end west of the duct to an inverter outside the east wall.
    let r = ok("scene_edit", json!({"file": fs, "edits": [{"op": "auto_route_cable",
        "route": {"name": "Home run", "kind": "dc_home_run"},
        "routing": {"face": "bld-1/roof-0", "from": [2.0, 5.0, 6.1], "to": [19.5, 5.0, 1.5], "clearance_m": 0.4}}]}));
    let cab = r["scene"]["cables"][0].clone();
    let path = cab["path"].as_array().unwrap();
    assert!(path.len() >= 4 && path[0] == json!([2.0, 5.0, 6.1]) && path[path.len() - 1] == json!([19.5, 5.0, 1.5]), "{cab}");
    let routes = ok("scene_cables", json!({"file": fs}));
    assert!(routes["routes"][0]["length_m"].as_f64().unwrap() > 17.5 + 4.0, "the detour around the duct is longer than the straight run: {routes}");
    // Dimensioned DXF sheet.
    let out = dir.join("sheet.dxf");
    let r = ok("scene_dxf_sheet", json!({"file": fs, "output": out.to_str().unwrap(), "options": {"paper": "A3", "title": "Dachplan", "date": "2026-12-10"}}));
    assert!(r["bytes"].as_u64().unwrap() > 2000);
    let text = std::fs::read_to_string(&out).unwrap();
    assert!(text.contains("SC_SHEET_FRAME") && text.contains("Dachplan") && text.contains("SCDIM_1"));
    // Plan tracing: a 30 m dimension spans 300 px; trace a 400 x 250 px building = 40 x 25 m.
    let r = ok("scene_trace_plan", json!({"file": fs, "image_size": [1000, 800],
        "calibration": {"mode": "scale", "a": [100, 700], "b": [400, 700], "distance_m": 30.0, "origin": [50.0, 0.0]},
        "footprints": [{"name": "Nachbar", "points": [[100, 600], [500, 600], [500, 350], [100, 350]], "eave_height_m": 7.5}]}));
    assert_eq!(r["trace"]["footprints_m"][0][0], json!([50.0, 10.0]));
    let n = r["scene"]["objects"].as_array().unwrap().iter().find(|o| o["name"] == "Nachbar").unwrap().clone();
    assert_eq!(n["kind"]["eave_height"], json!(7.5));
    assert_eq!(n["source"]["format"], json!("plan_trace"));
    let pv = ok("scene_trace_plan", json!({"file": fs, "image_size": [1000, 800], "preview": true,
        "calibration": {"mode": "scale", "a": [100, 700], "b": [400, 700], "distance_m": 30.0},
        "footprints": [{"points": [[100, 600], [500, 600], [500, 350]]}]}));
    assert_eq!(pv["preview"], json!(true));
    assert_eq!(call("scene_trace_plan", json!({"file": fs, "calibration": {"mode": "scale", "a": [0, 0], "b": [10, 0], "distance_m": 1.0}, "footprints": []}))["error"]["code"], json!("INVALID_ARGUMENT"));
}

#[test]
fn subhourly_shading_is_opt_in_and_default_is_bit_identical() {
    let dir = std::env::temp_dir().join(format!("sc-site-sub-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let f = dir.join("sub.solarcraft");
    let _ = std::fs::remove_file(&f);
    let fs = f.to_str().unwrap();
    ok("create_project", json!({"file": fs, "name": "Sub", "latitude": 4.711, "longitude": -74.072}));
    ok("set_mode", json!({"file": fs, "mode": "detailed"}));
    ok("use_demo_weather", json!({"file": fs}));
    ok("scene_edit", json!({"file": fs, "edits": [
        {"op": "add_object", "name": "Casa", "layer": "building", "kind": {"type": "building", "footprint": [[0, 0], [14, 0], [14, 9], [0, 9]], "eave_height": 5.5, "roof": {"type": "gable", "pitch_deg": 25}, "openings": []}},
        {"op": "add_object", "name": "Chimenea", "kind": {"type": "block", "center": [11.5, 2.5], "base_z": 5.0, "length": 0.7, "width": 0.7, "height": 2.6}},
    ]}));
    ok("scene_edit", json!({"file": fs, "edits": [{"op": "add_field", "name": "Sur", "mount": {"type": "roof", "face": "bld-1/roof-0"}}]}));
    ok("scene_bind", json!({"file": fs, "field": "fld-3", "array_id": "array-1"}));
    ok("scene_edit", json!({"file": fs, "edits": [{"op": "place_modules", "field": "fld-3"}]}));
    ok("scene_bind", json!({"file": fs, "field": "fld-3", "array_id": "array-1"}));
    let energy = |fs: &str| -> (f64, Value) {
        ok("simulate", json!({"file": fs}));
        let ex = ok("explain", json!({"file": fs}));
        (ex["annual"]["ac_kwh"].as_f64().unwrap(), ex["warnings"].clone())
    };
    let (base, w0) = energy(fs);
    assert!(!w0.as_array().unwrap().iter().any(|w| w["code"] == "SUBHOURLY_SHADING"));
    ok("scene_edit", json!({"file": fs, "edits": [{"op": "set_shading_step", "minutes": 15}]}));
    let (fine, w1) = energy(fs);
    assert!(w1.as_array().unwrap().iter().any(|w| w["code"] == "SUBHOURLY_SHADING"), "{w1}");
    assert!((fine - base).abs() / base < 0.03, "{fine} vs {base}");
    let bad = call("scene_edit", json!({"file": fs, "edits": [{"op": "set_shading_step", "minutes": 7}]}));
    assert_eq!(bad["ok"], json!(false));
    ok("scene_edit", json!({"file": fs, "edits": [{"op": "set_shading_step", "minutes": null}]}));
    let (again, _) = energy(fs);
    assert_eq!(again.to_bits(), base.to_bits());
}
