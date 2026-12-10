// SPDX-License-Identifier: GPL-3.0-or-later
//! Site and layout services: DEM terrain import and terrain horizon (LAY-006, SITE-021, SITE-011),
//! coordinate entry (SITE-001), plan-image tracing (LAY-004), module selection (LAY-008) and the
//! dimensioned DXF sheet (LAY-018). Edits go through the scene transaction, so each is one undo step.
use crate::scene_ops::{edit, scene_of};
use crate::{e, open, save, Result};
use serde_json::{json, Value};
use solarcraft_model::climate::HorizonProfile;
use solarcraft_scene::dem::{self, HeightGrid, HorizonOptions, TerrainOptions};
use solarcraft_scene::{apply, geo, Edit, Georef, Kind, Scene};
use std::path::Path;

fn bad(m: impl std::fmt::Display) -> crate::AppError { e("INVALID_ARGUMENT", m) }

fn opt_f64(p: &Value, k: &str) -> Result<Option<f64>> {
    match p.get(k) { None | Some(Value::Null) => Ok(None), Some(v) => v.as_f64().map(Some).ok_or_else(|| bad(format!("'{k}' must be a number"))) }
}

fn opt_point(p: &Value, k: &str) -> Result<Option<[f64; 2]>> {
    match p.get(k) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => serde_json::from_value::<[f64; 2]>(v.clone()).map(Some).map_err(|_| bad(format!("'{k}' must be [x, y]"))),
    }
}

/// The georeference terrain work is anchored at: the scene's, or the project site when the scene has none yet.
fn anchor(scene: &Scene, p: &solarcraft_model::Project) -> Georef {
    let g = scene.georef.clone();
    if g.latitude == 0.0 && g.longitude == 0.0 { Georef { latitude: p.site.latitude.value, longitude: p.site.longitude.value, ..g } } else { g }
}

fn horizon_options(params: &Value) -> Result<HorizonOptions> {
    let mut o = HorizonOptions::default();
    if let Some(v) = opt_f64(params, "step_deg")? { o.step_deg = v; }
    if let Some(v) = opt_f64(params, "max_distance_m")? { o.max_distance_m = v; }
    if let Some(v) = opt_f64(params, "eye_height_m")? { o.eye_height_m = v; }
    if let Some(v) = opt_f64(params, "refraction")? { o.refraction = v; }
    Ok(o)
}

fn horizon_summary(profile: &HorizonProfile) -> Value {
    let max = profile.points.iter().map(|p| p[1]).fold(0.0, f64::max);
    json!({"source": profile.source, "points": profile.points, "max_elevation_deg": max, "step_deg": profile.points.get(1).map(|p| p[0] - profile.points[0][0])})
}

/// Horizon from a DEM file: the DEM is resampled around the site in the true-north frame out to `max_distance_m`.
fn horizon_from_dem(d: &dem::Dem, g: &Georef, at: Option<[f64; 2]>, origin: Option<[f64; 2]>, o: &HorizonOptions) -> Result<(Vec<[f64; 2]>, Vec<String>)> {
    let src_cell = d.cell_m(g.latitude);
    let extent = o.max_distance_m.clamp(100.0, 100_000.0);
    let cell = src_cell.max(2.0 * extent / 899.0);
    let t = dem::resample_true_north(d, g, &TerrainOptions { extent_m: extent, cell_m: Some(cell), origin }).map_err(|m| e("DEM_IMPORT", m))?;
    let grid = HeightGrid { origin: t.origin, cell: t.cell, nx: t.nx, ny: t.ny, heights: &t.heights };
    let observer = geo::scene_to_true(at.unwrap_or([0.0, 0.0]), g.true_north_deg);
    let points = dem::horizon_profile(&grid, observer, 0.0, o).map_err(|m| e("HORIZON", m))?;
    Ok((points, t.notes))
}

/// `scene_import_dem {file, source, extent_m?, cell_m?, origin?, set_site_elevation?, horizon?}`: crop and resample a DEM
/// (ESRI ASCII `.asc`, XYZ text, GeoTIFF) into the scene's terrain grid and take the site elevation from it.
/// With `horizon` (true or an options object: `step_deg`, `max_distance_m`, ...) the site horizon is computed from the DEM too.
pub fn import_dem(path: &Path, source: &Path, params: &Value) -> Result<Value> {
    let bytes = std::fs::read(source).map_err(|x| e("DEM_IMPORT", format!("{}: {x}", source.display())))?;
    let name = source.file_name().and_then(|x| x.to_str()).unwrap_or("dem");
    let d = dem::parse(&bytes, name).map_err(|m| e("DEM_IMPORT", format!("{name}: {m}")))?;
    let (mut st, mut p) = open(path)?;
    let before = scene_of(&p);
    let g = anchor(&before, &p);
    let origin = opt_point(params, "origin")?;
    let o = TerrainOptions { extent_m: opt_f64(params, "extent_m")?.unwrap_or(1000.0), cell_m: opt_f64(params, "cell_m")?, origin };
    let t = dem::to_terrain(&d, &g, &o).map_err(|m| e("DEM_IMPORT", m))?;
    let mut properties = std::collections::BTreeMap::new();
    properties.insert("dem:source".to_string(), name.to_string());
    properties.insert("dem:site_elevation_m".to_string(), format!("{:.2}", t.site_elevation));
    properties.insert("dem:format".to_string(), d.format.to_string());
    let kind = Kind::Terrain { origin: t.origin, cell: t.cell, nx: t.nx, ny: t.ny, heights: t.heights.clone() };
    let existing = before.objects.iter().find(|x| matches!(x.kind, Kind::Terrain { .. }) && x.properties.contains_key("dem:source"));
    let mut edits = vec![match existing {
        Some(x) => Edit::UpdateObject { id: x.id.clone(), name: None, layer: None, kind: Some(kind), hidden: None, properties: Some(properties) },
        None => Edit::AddObject { id: None, name: "DEM terrain".into(), layer: Some("terrain".into()), kind, properties, source: Some(solarcraft_scene::Source { format: d.format.into(), file: name.into(), external_id: "dem".into(), local_geometry: false }) },
    }];
    let set_elevation = params.get("set_site_elevation").and_then(Value::as_bool).unwrap_or(true);
    if set_elevation { edits.push(Edit::SetGeoref { georef: Georef { elevation: t.site_elevation, ..before.georef.clone() } }); }
    let (scene, touched) = apply(&before, &edits).map_err(|x| e("SCENE_EDIT", x))?;
    let mut notes = t.notes.clone();
    let mut horizon = Value::Null;
    match params.get("horizon") {
        Some(Value::Bool(true)) | Some(Value::Object(_)) => {
            let ho = horizon_options(params.get("horizon").filter(|v| v.is_object()).unwrap_or(&Value::Null))?;
            let (points, n) = horizon_from_dem(&d, &g, None, origin, &ho)?;
            notes.extend(n);
            let profile = HorizonProfile::new(format!("terrain:{name}"), points).map_err(|m| e("HORIZON", m))?;
            horizon = horizon_summary(&profile);
            p.set_by_pointer("/site/horizon", serde_json::to_value(&profile).unwrap_or_default()).map_err(|m| e("INVALID_VALUE", m))?;
        }
        _ => {}
    }
    if set_elevation { p.set_by_pointer("/site/elevation", json!(t.site_elevation)).map_err(|m| e("INVALID_VALUE", m))?; }
    if before.has_bound_modules() || scene.has_bound_modules() { p.use_archived_scene_shading = false; }
    let issues = solarcraft_scene::validate(&scene);
    p.scene = Some(scene);
    save(&mut st, &p, &format!("scene:import_dem {name}"))?;
    let ground_fields: Vec<&str> = p.scene.as_ref().unwrap().fields.iter().filter(|f| matches!(f.mount, solarcraft_scene::place::Mount::Ground { .. })).map(|f| f.id.as_str()).collect();
    if !ground_fields.is_empty() { notes.push(format!("ground fields {} keep their placement; place modules again to follow the new terrain", ground_fields.join(", "))); }
    Ok(json!({"terrain": touched.first(), "nx": t.nx, "ny": t.ny, "cell_m": t.cell, "extent_m": (t.nx - 1) as f64 * t.cell / 2.0, "site_elevation_m": t.site_elevation,
        "relief_m": t.heights.iter().cloned().fold(f64::MIN, f64::max) - t.heights.iter().cloned().fold(f64::MAX, f64::min),
        "site_elevation_set": set_elevation, "horizon": horizon, "notes": notes, "issues": issues}))
}

/// `terrain_horizon {file, terrain?, source?, at?, step_deg?, max_distance_m?, eye_height_m?, refraction?, apply?}`: ray-march the
/// horizon from `at` (scene x, y; default the centre of the placed modules, else the origin) over a DEM file (`source`) or the
/// scene's terrain object, with earth-curvature correction, and set it as the site horizon (`apply`, default true).
pub fn terrain_horizon(path: &Path, params: &Value) -> Result<Value> {
    let (mut st, mut p) = open(path)?;
    let scene = scene_of(&p);
    let g = anchor(&scene, &p);
    let o = horizon_options(params)?;
    let at = opt_point(params, "at")?.or_else(|| {
        let centres: Vec<[f64; 3]> = scene.fields.iter().flat_map(|f| f.modules.iter().map(|m| m.center())).collect();
        (!centres.is_empty()).then(|| [centres.iter().map(|c| c[0]).sum::<f64>() / centres.len() as f64, centres.iter().map(|c| c[1]).sum::<f64>() / centres.len() as f64])
    });
    let (points, label, notes) = if let Some(src) = params.get("source").and_then(Value::as_str) {
        let bytes = std::fs::read(src).map_err(|x| e("DEM_IMPORT", format!("{src}: {x}")))?;
        let name = Path::new(src).file_name().and_then(|x| x.to_str()).unwrap_or("dem").to_string();
        let d = dem::parse(&bytes, &name).map_err(|m| e("DEM_IMPORT", format!("{name}: {m}")))?;
        let (points, notes) = horizon_from_dem(&d, &g, at, opt_point(params, "origin")?, &o)?;
        (points, format!("terrain:{name}"), notes)
    } else {
        let id = params.get("terrain").and_then(Value::as_str);
        let obj = scene.objects.iter().find(|x| matches!(x.kind, Kind::Terrain { .. }) && id.is_none_or(|i| i == x.id))
            .ok_or_else(|| e("NOT_FOUND", "no terrain object in the scene; import a DEM first or pass `source`"))?;
        let Kind::Terrain { origin, cell, nx, ny, heights } = &obj.kind else { unreachable!() };
        let grid = HeightGrid { origin: *origin, cell: *cell, nx: *nx, ny: *ny, heights };
        let points = dem::horizon_profile(&grid, at.unwrap_or([0.0, 0.0]), g.true_north_deg, &o).map_err(|m| e("HORIZON", m))?;
        let reach = (nx.max(ny) - 1) as f64 * cell / 2.0;
        let note = format!("terrain {} reaches about {reach:.0} m; hills farther away are not seen (pass a DEM `source` for a longer horizon)", obj.id);
        (points, format!("terrain:{}", obj.id), vec![note])
    };
    let profile = HorizonProfile::new(label, points).map_err(|m| e("HORIZON", m))?;
    let apply_it = params.get("apply").and_then(Value::as_bool).unwrap_or(true);
    if apply_it {
        p.set_by_pointer("/site/horizon", serde_json::to_value(&profile).unwrap_or_default()).map_err(|m| e("INVALID_VALUE", m))?;
        save(&mut st, &p, "terrain horizon")?;
    }
    Ok(json!({"horizon": horizon_summary(&profile), "observer": at.unwrap_or([0.0, 0.0]), "applied": apply_it, "notes": notes,
        "issues": solarcraft_model::validate::validate(&p)}))
}

/// `parse_coordinates {text, file?, apply?}`: decimal degrees, DMS, degrees-decimal-minutes or UTM text to latitude/longitude
/// (with the UTM position and formatted forms). With `file` and `apply` the project's site is set to it.
pub fn parse_coordinates(params: &Value) -> Result<Value> {
    let text = params.get("text").and_then(Value::as_str).ok_or_else(|| bad("missing parameter 'text'"))?;
    let c = geo::parse_coordinate(text).map_err(|m| e("COORDINATE_PARSE", m))?;
    let utm = c.utm.unwrap_or_else(|| geo::to_utm(c.latitude, c.longitude, None));
    let dms = |v: f64, pos: char, neg: char| {
        let a = v.abs();
        let (d, m) = (a.floor(), ((a - a.floor()) * 60.0).floor());
        format!("{}°{:02}'{:05.2}\"{}", d, m, ((a - d) * 60.0 - m) * 60.0, if v >= 0.0 { pos } else { neg })
    };
    let mut out = json!({"latitude": c.latitude, "longitude": c.longitude, "format": c.format,
        "utm": {"zone": utm.zone, "hemisphere": if utm.north { "N" } else { "S" }, "easting": utm.easting, "northing": utm.northing},
        "dms": format!("{} {}", dms(c.latitude, 'N', 'S'), dms(c.longitude, 'E', 'W')), "applied": false});
    if params.get("apply").and_then(Value::as_bool).unwrap_or(false) {
        let file = params.get("file").and_then(Value::as_str).ok_or_else(|| bad("'apply' needs 'file'"))?;
        let (mut st, mut p) = open(Path::new(file))?;
        p.set_by_pointer("/site/latitude", json!(c.latitude)).map_err(|m| e("INVALID_VALUE", m))?;
        p.set_by_pointer("/site/longitude", json!(c.longitude)).map_err(|m| e("INVALID_VALUE", m))?;
        if let Some(s) = &mut p.scene { if s.georef.latitude == 0.0 && s.georef.longitude == 0.0 || params.get("scene").and_then(Value::as_bool).unwrap_or(false) { s.georef.latitude = c.latitude; s.georef.longitude = c.longitude; } }
        save(&mut st, &p, "site coordinates")?;
        out["applied"] = json!(true);
    }
    Ok(out)
}

/// `scene_trace_plan {file, calibration, image_size?, image?, footprints, preview?}`: calibrate a plan image (two reference points
/// and a distance, two georeferenced points, or a surveyed rectangle in perspective) and turn traced pixel outlines into buildings.
pub fn trace_plan(path: &Path, params: &Value) -> Result<Value> {
    use solarcraft_scene::trace::{footprint_edits, PlanCalibration, TracedFootprint};
    let cal: PlanCalibration = serde_json::from_value(params.get("calibration").cloned().ok_or_else(|| bad("missing parameter 'calibration'"))?).map_err(|x| bad(format!("calibration: {x}")))?;
    let traces: Vec<TracedFootprint> = serde_json::from_value(params.get("footprints").cloned().ok_or_else(|| bad("missing parameter 'footprints'"))?).map_err(|x| bad(format!("footprints: {x}")))?;
    let image = params.get("image").and_then(Value::as_str);
    let size = match (opt_point(params, "image_size")?, image) {
        (Some(s), _) => s,
        (None, Some(img)) => {
            let (w, h) = image::ImageReader::open(img).map_err(|x| e("PLAN_IMAGE", format!("{img}: {x}")))?.with_guessed_format().map_err(|x| e("PLAN_IMAGE", x))?
                .into_dimensions().map_err(|x| e("PLAN_IMAGE", format!("{img}: {x}")))?;
            [f64::from(w), f64::from(h)]
        }
        (None, None) => return Err(bad("pass 'image_size' [width, height] in pixels or an 'image' file")),
    };
    let name = image.and_then(|i| Path::new(i).file_name().and_then(|x| x.to_str())).unwrap_or("plan image");
    let (_, p) = open(path)?;
    let scene = scene_of(&p);
    let (edits, rings, how) = footprint_edits(&anchor(&scene, &p), &cal, size, name, &traces).map_err(|m| e("PLAN_TRACE", m))?;
    let mut out = edit(path, &serde_json::to_value(&edits).map_err(|x| e("PLAN_TRACE", x))?, params.get("preview").and_then(Value::as_bool).unwrap_or(false))?;
    out["trace"] = json!({"calibration": how, "footprints_m": rings, "image_size": size});
    Ok(out)
}

/// `scene_select {file, ids?, rect?: [x0, y0, x1, y1], intersect?, field?}`: modules by id and/or plan rectangle.
pub fn select_modules(path: &Path, params: &Value) -> Result<Value> {
    let (_, p) = open(path)?;
    let s = scene_of(&p);
    let ids: Vec<String> = match params.get("ids") { None | Some(Value::Null) => vec![], Some(v) => serde_json::from_value(v.clone()).map_err(|_| bad("'ids' must be a list of module ids"))? };
    let rect: Option<[f64; 4]> = match params.get("rect") { None | Some(Value::Null) => None, Some(v) => Some(serde_json::from_value(v.clone()).map_err(|_| bad("'rect' must be [x0, y0, x1, y1]"))?) };
    let found = solarcraft_scene::manual::select(&s, &ids, rect, params.get("intersect").and_then(Value::as_bool).unwrap_or(false), params.get("field").and_then(Value::as_str))
        .map_err(|(c, m)| e(if c == "NOT_FOUND" { "NOT_FOUND" } else { "INVALID_ARGUMENT" }, m))?;
    Ok(json!({"count": found.len(), "modules": found}))
}

/// `scene_dxf_sheet {file, output, options?}`: DXF with a paper frame, title block and dimension groups.
pub fn dxf_sheet(path: &Path, output: &Path, options: &Value) -> Result<Value> {
    let (_, p) = open(path)?;
    let s = scene_of(&p);
    let mut o: solarcraft_scene::io::dxf::SheetOptions = if options.is_null() { Default::default() } else { serde_json::from_value(options.clone()).map_err(|x| bad(format!("options: {x}")))? };
    if o.project.is_empty() { o.project = p.name.value.clone(); }
    let (bytes, fid) = solarcraft_scene::io::dxf::export_sheet(&s, &o).map_err(|m| e("DXF_SHEET", m))?;
    std::fs::write(output, &bytes).map_err(|x| e("EXPORT", x))?;
    Ok(json!({"file": output, "bytes": bytes.len(), "fidelity": fid, "sheet": {"paper": o.paper, "scale": o.scale}}))
}
