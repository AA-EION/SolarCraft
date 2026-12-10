// SPDX-License-Identifier: GPL-3.0-or-later
//! Scene library, fire rules, shade animation, shading frequency, loss heat map
//! and cable routes (LAY-005, 007, 009, 012, 015, 019) for the shells, CLI and MCP.
use crate::scene_ops::scene_of;
use crate::{e, latest_results, open, Result};
use serde_json::{json, Value};
use solarcraft_model::Project;
use solarcraft_pv::spa::{delta_t_estimate, solar_position, Observer};
use solarcraft_scene::shade::ShadeOptions;
use std::collections::HashMap;
use std::path::Path;

const YEAR: i64 = 2025;
const DAYS: [u32; 12] = [31, 28, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];

/// Sun position (elevation, azimuth from true north) at local mean solar time `hour` on a date.
fn sun(p: &Project, month: u32, day: u32, hour: f64) -> (f64, f64) {
    let unix = solarcraft_pv::days_from_civil(YEAR, month, day) as f64 * 86400.0 + hour * 3600.0 - p.site.longitude.value / 15.0 * 3600.0;
    let o = Observer::new(p.site.latitude.value, p.site.longitude.value, p.site.elevation.value);
    let s = solar_position(unix, &o, delta_t_estimate(2025.0));
    (s.apparent_elevation, s.azimuth)
}

fn num(params: &Value, k: &str, default: f64) -> f64 { params.get(k).and_then(Value::as_f64).unwrap_or(default) }

/// `scene_library`: the built-in object library and the fire-rule presets.
pub fn library() -> Value {
    json!({"items": solarcraft_scene::library::catalog(),
        "insert": "scene_edit op add_from_library {item, params, at:[x,y], base_z?, on_face?, rotation_deg?, name?, layer?}",
        "rule_presets": solarcraft_scene::rules::PRESETS.iter().map(|(n, d)| json!({"name": n, "description": d})).collect::<Vec<_>>()})
}

/// `scene_rules`: rule presets and, per field with rules, compliance of the placed modules.
pub fn rules(path: &Path) -> Result<Value> {
    let (_, p) = open(path)?;
    let s = scene_of(&p);
    let fields: Vec<Value> = s.fields.iter().filter_map(|f| solarcraft_scene::rules::check(&s, f).map(|r| match r {
        Ok(c) => serde_json::to_value(c).unwrap_or_default(),
        Err(m) => json!({"field": f.id, "error": m}),
    })).collect();
    Ok(json!({"presets": solarcraft_scene::rules::PRESETS.iter().map(|(n, d)| json!({"name": n, "description": d})).collect::<Vec<_>>(), "fields": fields}))
}

/// `scene_shade_frames`: sun positions and shadows for one day. Params: month (1–12), day, step_minutes (default 30).
pub fn shade_frames(path: &Path, params: &Value) -> Result<Value> {
    let (_, p) = open(path)?;
    let s = scene_of(&p);
    let month = num(params, "month", 6.0) as u32;
    let day = num(params, "day", 21.0) as u32;
    let step = num(params, "step_minutes", 30.0);
    if !(1..=12).contains(&month) || day == 0 || day > DAYS[month as usize - 1] || !(5.0..=240.0).contains(&step) {
        return Err(e("INVALID_ARGUMENT", "month 1–12, a valid day, step_minutes 5–240"));
    }
    let mut suns = vec![];
    let mut minute = 0.0;
    while minute < 1440.0 {
        let (el, az) = sun(&p, month, day, minute / 60.0);
        if el > 0.0 { suns.push((format!("{:02}:{:02}", (minute / 60.0) as u32, (minute % 60.0) as u32), el, az)); }
        minute += step;
    }
    let frames = solarcraft_scene::shadeviz::shade_frames(&s, &suns, &ShadeOptions::default());
    Ok(json!({"date": format!("{YEAR}-{month:02}-{day:02}"), "time": "local mean solar time", "latitude": p.site.latitude.value, "longitude": p.site.longitude.value, "frames": frames}))
}

/// One viewport frame: module id → shaded fraction in % for the sun at `hour` (for `color_by` shading in the viewport).
pub fn frame_losses(p: &Project, month: u32, day: u32, hour: f64) -> HashMap<String, f64> {
    let s = scene_of(p);
    let (el, az) = sun(p, month, day, hour);
    let f = solarcraft_scene::shadeviz::shade_frames(&s, &[(String::new(), el, az)], &ShadeOptions::default());
    f.into_iter().flat_map(|f| f.modules).map(|m| (m.id, m.shaded_fraction * 100.0)).collect()
}

/// `scene_shade_frequency`: hours per month each module is shaded (hourly, local mean solar time).
pub fn shade_frequency(path: &Path, params: &Value) -> Result<Value> {
    let (_, p) = open(path)?;
    let s = scene_of(&p);
    let threshold = num(params, "threshold", 0.05);
    let mut suns = vec![];
    for (m, days) in DAYS.iter().enumerate() {
        for d in 1..=*days { for h in 0..24 {
            let (el, az) = sun(&p, m as u32 + 1, d, h as f64 + 0.5);
            if el > 0.0 { suns.push((m, el, az)); }
        } }
    }
    let rows = solarcraft_scene::shadeviz::shade_frequency(&s, &suns, threshold, &ShadeOptions::default());
    Ok(json!({"threshold": threshold, "daylight_hours": suns.len(), "modules": rows}))
}

/// `scene_heatmap`: annual loss by module as SVG or PNG (by the output extension), from the latest results.
pub fn heatmap(path: &Path, output: &Path) -> Result<Value> {
    let (_, p) = open(path)?;
    let r = latest_results(path)?.ok_or_else(|| e("NO_RESULTS", "No results yet; run the simulation first."))?;
    let losses: HashMap<String, f64> = r.module_shading.iter().flat_map(|f| f.modules.iter().map(|m| (m.id.clone(), m.beam_loss_pct))).collect();
    let s = scene_of(&p);
    let png = output.extension().and_then(|x| x.to_str()).is_some_and(|x| x.eq_ignore_ascii_case("png"));
    let bytes = if png { solarcraft_scene::shadeviz::heatmap_png(&s, &losses, 1200, 800) } else { solarcraft_scene::shadeviz::heatmap_svg(&s, &losses, &format!("{} - annual beam loss by module", p.name.value)).into_bytes() };
    std::fs::write(output, &bytes).map_err(|x| e("EXPORT", x))?;
    Ok(json!({"file": output, "bytes": bytes.len(), "modules": losses.len(), "format": if png { "png" } else { "svg" }}))
}

/// `scene_cables`: cable routes and trays with 3D lengths and the cable-plan circuits that use them.
pub fn cables(path: &Path) -> Result<Value> {
    let (_, p) = open(path)?;
    let s = scene_of(&p);
    let rows: Vec<Value> = s.cables.iter().map(|c| {
        let used: Vec<&str> = p.cable_plan.iter().filter(|x| x.source_route.as_deref() == Some(c.id.as_str())).map(|x| x.label.as_str()).collect();
        json!({"id": c.id, "name": c.name, "kind": c.kind, "string": c.string, "unit": c.unit, "points": c.path.len(),
            "path_length_m": c.path_length_m(), "slack_m": c.slack_m, "length_m": c.length_m(), "circuits": c.circuits, "cable_plan": used})
    }).collect();
    let total = |k: solarcraft_scene::cables::CableKind| s.cables.iter().filter(|c| c.kind == k).map(|c| c.length_m() * f64::from(c.circuits)).sum::<f64>();
    use solarcraft_scene::cables::CableKind as K;
    Ok(json!({"routes": rows, "totals_m": {"dc_home_run": total(K::DcHomeRun), "dc_main": total(K::DcMain), "ac": total(K::Ac), "tray": total(K::Tray)},
        "note": "Use cable_plan mode import_routes or sync_routes to bring the lengths into the cable plan (losses, bill of materials)."}))
}
