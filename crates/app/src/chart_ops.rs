// SPDX-License-Identifier: GPL-3.0-or-later
//! Configurable diagrams (RPT-009): a user-defined chart spec (channels of the results catalog,
//! aggregation, chart type, day range, energy unit) rendered to SVG or PNG, saved in the project's
//! report settings (`/report/charts`) and printed as extra figures in the extended and planner reports.
use crate::results_export::{load, table, weather, Resolution};
use crate::{e, open, save, Result};
use serde_json::{json, Value};
use solarcraft_engine::series::Agg;
use solarcraft_model::report::{ChartAggregation, ChartKind, ChartSpec};
use solarcraft_report::charts::{custom_chart, CustomChart, MAX_CHART_BARS};
use solarcraft_report::i18n::{month_abbr, Lang};
use std::path::Path;

const MONTH_START: [u32; 12] = [0, 31, 59, 90, 120, 151, 181, 212, 243, 273, 304, 334];
const MAX_CHANNELS: usize = 8;

fn bad(message: impl std::fmt::Display) -> crate::AppError { e("INVALID_ARGUMENT", message) }

fn resolution(a: ChartAggregation) -> Resolution {
    match a { ChartAggregation::Hourly => Resolution::Hourly, ChartAggregation::Daily => Resolution::Daily, ChartAggregation::Monthly => Resolution::Monthly, ChartAggregation::Annual => Resolution::Annual }
}

/// Cheap checks that need no results.
pub fn validate(spec: &ChartSpec) -> Result<()> {
    if spec.channels.is_empty() { return Err(bad("a chart needs at least one channel (see results_channels)")); }
    if spec.channels.len() > MAX_CHANNELS { return Err(bad(format!("a chart shows at most {MAX_CHANNELS} channels"))); }
    let (start, end) = (spec.start_day.unwrap_or(1), spec.end_day.unwrap_or(365));
    if !(1..=365).contains(&start) || !(1..=365).contains(&end) || start > end { return Err(bad("start_day and end_day must satisfy 1 <= start_day <= end_day <= 365")); }
    if spec.y_max.is_some_and(|m| !m.is_finite()) { return Err(bad("y_max must be a number")); }
    if spec.id.len() > 64 || spec.id.chars().any(|c| !(c.is_alphanumeric() || c == '_' || c == '-')) { return Err(bad("chart id may use letters, digits, - and _ (up to 64)")); }
    Ok(())
}

/// First and last 0-based day of the year covered by a row stamp (`2025`, `2025-03`, `2025-03-07`, `2025-03-07 14:00`).
fn row_days(stamp: &str) -> (u32, u32) {
    let part = |i: usize| stamp.split([' ', '-']).nth(i).and_then(|t| t.parse::<u32>().ok());
    match (part(1), part(2)) {
        (Some(m), Some(d)) => { let day = MONTH_START[(m as usize).clamp(1, 12) - 1] + d - 1; (day, day) }
        (Some(m), None) => { let m = (m as usize).clamp(1, 12) - 1; (MONTH_START[m], MONTH_START.get(m + 1).map_or(364, |n| n - 1)) }
        _ => (0, 364),
    }
}

/// Render a spec for the latest results: `(svg, metadata)`.
pub fn render(path: &Path, spec: &ChartSpec, lang: Lang) -> Result<(String, Value)> {
    validate(spec)?;
    let run = load(path)?;
    let weather_keys = ["ghi_w_m2", "dni_w_m2", "dhi_w_m2", "temp_air_c", "wind_m_s"];
    let w = if spec.channels.iter().any(|c| weather_keys.contains(&c.as_str())) { weather(&run) } else { None };
    let (stamps, columns) = table(&run, w.as_ref(), &spec.channels, resolution(spec.aggregation), false)?;
    let (start, end) = (spec.start_day.unwrap_or(1) - 1, spec.end_day.unwrap_or(365) - 1);
    let keep: Vec<usize> = stamps.iter().enumerate().filter(|(_, s)| { let (a, b) = row_days(s); b >= start && a <= end }).map(|(i, _)| i).collect();
    if keep.is_empty() { return Err(bad("no data in the chosen day range")); }
    let energy = |unit: &str| unit == "Wh";
    let unit_of = |c: &crate::results_export::Column| if energy(&c.unit) { spec.energy_unit.label().to_string() } else { c.unit.clone() };
    let unit = unit_of(&columns[0]);
    if let Some(other) = columns.iter().find(|c| unit_of(c) != unit) {
        return Err(bad(format!("channels '{}' ({}) and '{}' ({}) have different units and cannot share an axis; make one chart per unit", columns[0].channel.key, unit, other.channel.key, unit_of(other))));
    }
    if spec.kind == ChartKind::StackedBar && columns.iter().any(|c| c.channel.agg == Agg::Mean) { return Err(bad("stacked bars add the channels up; use bar or line for irradiance, temperature or state of charge")); }
    if matches!(spec.kind, ChartKind::Bar | ChartKind::StackedBar) && keep.len() > MAX_CHART_BARS {
        return Err(bad(format!("{} bars exceed the limit of {MAX_CHART_BARS}; use a coarser aggregation or a shorter day range", keep.len())));
    }
    let months = month_abbr(lang);
    let label = |stamp: &str| -> String {
        match spec.aggregation {
            ChartAggregation::Monthly => stamp.rsplit('-').next().and_then(|m| m.parse::<usize>().ok()).and_then(|m| months.get(m.wrapping_sub(1))).map_or(stamp.to_string(), |m| m.to_string()),
            ChartAggregation::Hourly => stamp.get(5..13).unwrap_or(stamp).to_string(),
            ChartAggregation::Daily => stamp.get(5..).unwrap_or(stamp).to_string(),
            ChartAggregation::Annual => stamp.to_string(),
        }
    };
    let scale = |c: &crate::results_export::Column| if energy(&c.unit) { spec.energy_unit.from_wh() } else { 1.0 };
    let series: Vec<(String, Vec<f64>)> = columns.iter().map(|c| {
        let name = solarcraft_report::channels::label(lang, &c.channel.key, &c.channel.label);
        (name, keep.iter().map(|&i| c.values[i] * scale(c)).collect())
    }).collect();
    let totals: Vec<Value> = columns.iter().zip(&series).map(|(c, (_, v))| {
        let sum: f64 = v.iter().sum();
        json!({"key": c.channel.key, "value": if c.channel.agg == Agg::Mean { sum / v.len().max(1) as f64 } else { sum }, "aggregate": if c.channel.agg == Agg::Mean { "mean" } else { "sum" }})
    }).collect();
    let chart = CustomChart { kind: spec.kind, title: spec.title.clone(), x_labels: keep.iter().map(|&i| label(&stamps[i])).collect(), series, unit: unit.clone(), y_max: spec.y_max };
    let svg = custom_chart(&chart, lang);
    let meta = json!({"id": spec.id, "points": keep.len(), "unit": unit, "totals": totals, "inputs_hash": run.result.manifest.inputs_hash});
    Ok((svg, meta))
}

fn spec_param(path: &Path, params: &Value) -> Result<ChartSpec> {
    if let Some(spec) = params.get("spec") { return serde_json::from_value(spec.clone()).map_err(|x| bad(format!("spec: {x}"))); }
    let id = params.get("id").and_then(Value::as_str).ok_or_else(|| bad("give a chart spec or the id of a saved chart"))?;
    let (_, project) = open(path)?;
    project.report.charts.iter().find(|c| c.id == id).cloned().ok_or_else(|| e("NOT_FOUND", format!("no saved chart '{id}'")))
}

/// `chart`: `{file, spec | id, format?: svg|png, output?, lang?, scale?}`.
pub fn chart(path: &Path, params: &Value, default_lang: &str) -> Result<Value> {
    let spec = spec_param(path, params)?;
    let lang = Lang::parse(params.get("lang").and_then(Value::as_str).unwrap_or(default_lang)).ok_or_else(|| bad("unsupported language"))?;
    let format = params.get("format").and_then(Value::as_str).unwrap_or("svg");
    let (svg, meta) = render(path, &spec, lang)?;
    let mut out = json!({"format": format, "chart": meta});
    let bytes: Vec<u8> = match format {
        "svg" => svg.clone().into_bytes(),
        "png" => {
            let scale = params.get("scale").and_then(Value::as_f64).unwrap_or(2.0).clamp(0.5, 6.0) as f32;
            solarcraft_report::svg_png(&svg, scale).map_err(|x| e("RENDER", x))?
        }
        _ => return Err(bad("format must be svg or png")),
    };
    out["bytes"] = json!(bytes.len());
    match params.get("output").and_then(Value::as_str) {
        Some(file) => { std::fs::write(file, &bytes).map_err(|x| e("FILE_WRITE", format!("{file}: {x}")))?; out["output"] = json!(file); }
        None if format == "svg" => out["svg"] = json!(svg),
        None => { use base64::{engine::general_purpose::STANDARD, Engine}; out["png_base64"] = json!(STANDARD.encode(&bytes)); }
    }
    Ok(out)
}

/// `chart_list`: saved specs with whether each can be drawn from the current results.
pub fn list(path: &Path) -> Result<Value> {
    let (_, project) = open(path)?;
    let rows: Vec<Value> = project.report.charts.iter().map(|c| {
        let status = match render(path, c, Lang::En) { Ok(_) => json!({"ok": true}), Err(x) => json!({"ok": false, "error": x.message}) };
        json!({"spec": c, "status": status})
    }).collect();
    Ok(json!({"charts": rows}))
}

/// `chart_save`: `{file, spec}`; replaces a saved chart with the same id. An empty id is generated.
pub fn save_spec(path: &Path, params: &Value) -> Result<Value> {
    let mut spec: ChartSpec = serde_json::from_value(params.get("spec").cloned().ok_or_else(|| bad("missing parameter 'spec'"))?).map_err(|x| bad(format!("spec: {x}")))?;
    validate(&spec)?;
    let (mut store, mut project) = open(path)?;
    if spec.id.is_empty() {
        spec.id = (1..).map(|n| format!("chart-{n}")).find(|id| !project.report.charts.iter().any(|c| &c.id == id)).unwrap_or_default();
    }
    if project.report.charts.len() >= 24 && !project.report.charts.iter().any(|c| c.id == spec.id) { return Err(bad("a project keeps at most 24 saved charts")); }
    match project.report.charts.iter_mut().find(|c| c.id == spec.id) { Some(slot) => *slot = spec.clone(), None => project.report.charts.push(spec.clone()) }
    save(&mut store, &project, "chart_save")?;
    Ok(json!({"saved": spec, "count": project.report.charts.len()}))
}

/// `chart_delete`: `{file, id}`.
pub fn delete_spec(path: &Path, params: &Value) -> Result<Value> {
    let id = params.get("id").and_then(Value::as_str).ok_or_else(|| bad("missing parameter 'id'"))?;
    let (mut store, mut project) = open(path)?;
    let before = project.report.charts.len();
    project.report.charts.retain(|c| c.id != id);
    if project.report.charts.len() == before { return Err(e("NOT_FOUND", format!("no saved chart '{id}'"))); }
    save(&mut store, &project, "chart_delete")?;
    Ok(json!({"deleted": id, "count": project.report.charts.len()}))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn row_days_cover_the_stamp() {
        assert_eq!(row_days("2025-01-01 05:00"), (0, 0));
        assert_eq!(row_days("2025-02-01"), (31, 31));
        assert_eq!(row_days("2025-02"), (31, 58));
        assert_eq!(row_days("2025-12"), (334, 364));
        assert_eq!(row_days("2025"), (0, 364));
    }
    #[test]
    fn spec_validation() {
        let mut s = ChartSpec { id: "a".into(), title: String::new(), channels: vec!["pv_ac".into()], aggregation: Default::default(), kind: Default::default(), start_day: None, end_day: None, energy_unit: Default::default(), y_max: None };
        assert!(validate(&s).is_ok());
        s.start_day = Some(100); s.end_day = Some(10);
        assert!(validate(&s).is_err());
        s.start_day = None; s.end_day = None; s.channels.clear();
        assert!(validate(&s).is_err());
    }
}
