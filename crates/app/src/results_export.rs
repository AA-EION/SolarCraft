// SPDX-License-Identifier: GPL-3.0-or-later
//! Results export (CSV or JSON) at hourly, daily, monthly or annual resolution,
//! the channel catalog and the day × hour matrix behind the carpet plots.
//!
//! Time basis: the simulation's local standard time (UTC offset of the site, no
//! daylight saving) in a 365-day reference year labelled 2025. Timestamps mark the
//! start of the interval. Numbers never use a locale; the decimal separator is
//! `.` unless `decimal` is `","`.
use crate::{e, open, Result};
use serde_json::{json, Value};
use solarcraft_engine::series::{self, Agg, Channel};
use solarcraft_engine::SimResult;
use std::path::Path;

const REFERENCE_YEAR: u32 = 2025;
const MONTH_START: [u32; 12] = [0, 31, 59, 90, 120, 151, 181, 212, 243, 273, 304, 334];
const TIME_BASIS: &str = "Local standard time (site UTC offset, no daylight saving), 365-day reference year labelled 2025; \
timestamps mark the start of the interval.";

fn bad(message: impl std::fmt::Display) -> crate::AppError { e("INVALID_ARGUMENT", message) }

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Resolution { Hourly, Daily, Monthly, Annual }

impl Resolution {
    fn parse(text: &str) -> Result<Self> {
        Ok(match text { "hourly" => Self::Hourly, "daily" => Self::Daily, "monthly" => Self::Monthly, "annual" => Self::Annual,
            _ => return Err(bad("aggregation must be hourly, daily, monthly or annual")) })
    }
    fn name(self) -> &'static str { match self { Self::Hourly => "hourly", Self::Daily => "daily", Self::Monthly => "monthly", Self::Annual => "annual" } }
}

pub(crate) struct Run { pub(crate) project: solarcraft_model::Project, pub(crate) result: SimResult, store: solarcraft_store::Store }

pub(crate) fn load(path: &Path) -> Result<Run> {
    let (store, project) = open(path)?;
    let result = crate::current_results(&store, &project)?.ok_or_else(|| e("NO_RESULTS", "No results yet. Run the simulation first."))?;
    Ok(Run { project, result, store })
}

pub(crate) fn weather(run: &Run) -> Option<solarcraft_weather::Weather> { crate::load_weather(&run.store, &run.project).ok().map(|(w, _)| w) }

/// Month (1-based) and day of month (1-based) of a 0-based day of the reference year.
fn month_day(day: u32) -> (u32, u32) {
    let month = (0..12).rev().find(|&m| MONTH_START[m] <= day).unwrap_or(0);
    (month as u32 + 1, day - MONTH_START[month] + 1)
}

fn requested(params: &Value, key: &str) -> Result<Option<Vec<String>>> {
    match params.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(text)) if text == "all" => Ok(Some(vec!["all".into()])),
        Some(Value::String(text)) => Ok(Some(text.split(',').map(|k| k.trim().to_string()).filter(|k| !k.is_empty()).collect())),
        Some(Value::Array(list)) => list.iter().map(|k| k.as_str().map(String::from).ok_or_else(|| bad(format!("{key} must be a list of strings")))).collect::<Result<_>>().map(Some),
        Some(_) => Err(bad(format!("{key} must be a list of channel keys or \"all\""))),
    }
}

pub(crate) struct Column { pub(crate) channel: Channel, pub(crate) unit: String, pub(crate) values: Vec<f64> }

/// Aggregate the chosen channels. Returns the timestamps and one column per channel.
pub(crate) fn table(run: &Run, w: Option<&solarcraft_weather::Weather>, keys: &[String], resolution: Resolution, kwh: bool) -> Result<(Vec<String>, Vec<Column>)> {
    let r = &run.result;
    let order = series::local_order(r);
    let group_of = |hour: u32| -> usize { match resolution {
        Resolution::Hourly => hour as usize, Resolution::Daily => (hour / 24) as usize,
        Resolution::Monthly => month_day(hour / 24).0 as usize - 1, Resolution::Annual => 0 } };
    let groups = match resolution { Resolution::Hourly => 8760, Resolution::Daily => 365, Resolution::Monthly => 12, Resolution::Annual => 1 };
    // Group of each simulation hour; a group not covered by any hour stays empty.
    let slot: Vec<usize> = (0..order.len()).map(|k| group_of(series::local_hour(r, k))).collect();
    let mut count = vec![0u32; groups];
    for &g in &slot { count[g] += 1; }
    let used: Vec<usize> = (0..groups).filter(|&g| count[g] > 0).collect();
    let stamp = |g: usize| -> String { match resolution {
        Resolution::Hourly => { let (m, d) = month_day(g as u32 / 24); format!("{REFERENCE_YEAR}-{m:02}-{d:02} {:02}:00", g % 24) }
        Resolution::Daily => { let (m, d) = month_day(g as u32); format!("{REFERENCE_YEAR}-{m:02}-{d:02}") }
        Resolution::Monthly => format!("{REFERENCE_YEAR}-{:02}", g + 1),
        Resolution::Annual => REFERENCE_YEAR.to_string() } };
    let mut columns = vec![];
    for key in keys {
        let channel = series::channel(r, key).ok_or_else(|| bad(format!("unknown channel '{key}' (see results_channels)")))?;
        let values = series::values(r, w, key).ok_or_else(|| bad(format!("channel '{key}' is not available in this run")))?;
        let convert = kwh && channel.unit == "Wh";
        let mut sums = vec![0.0f64; groups];
        for (k, &value) in values.iter().enumerate() { sums[slot[k]] += value; }
        let out: Vec<f64> = used.iter().map(|&g| {
            let total = if channel.agg == Agg::Mean { sums[g] / f64::from(count[g]) } else { sums[g] };
            if convert { total / 1000.0 } else { total }
        }).collect();
        let unit = if convert { "kWh".to_string() } else { channel.unit.to_string() };
        columns.push(Column { channel, unit, values: out });
    }
    Ok((used.iter().map(|&g| stamp(g)).collect(), columns))
}

fn number(value: f64, decimals: usize, comma: bool) -> String {
    if !value.is_finite() { return String::new(); }
    let text = format!("{value:.decimals$}");
    let text = if text.starts_with('-') && text[1..].chars().all(|c| c == '0' || c == '.') { text[1..].to_string() } else { text };
    if comma { text.replace('.', ",") } else { text }
}

fn parse_separator(params: &Value, comma: bool) -> Result<char> {
    let separator = match params.get("separator").and_then(Value::as_str) {
        None => if comma { ';' } else { ',' },
        Some("," | "comma") => ',', Some(";" | "semicolon") => ';', Some("\t" | "tab") => '\t', Some("|" | "pipe") => '|', Some(" " | "space") => ' ',
        Some(other) => return Err(bad(format!("separator must be a comma, semicolon, tab, pipe or space, not '{other}'"))),
    };
    if comma && separator == ',' { return Err(bad("a decimal comma cannot be combined with a comma separator")); }
    Ok(separator)
}

/// `export_results`: `{file, output?, format: csv|json, aggregation, channels, energy_unit: kwh|wh, decimal: "."|",", separator, decimals, header: units|names|none, comment_header}`.
pub fn export_results(path: &Path, params: &Value) -> Result<Value> {
    let run = load(path)?;
    let resolution = Resolution::parse(params.get("aggregation").and_then(Value::as_str).unwrap_or("hourly"))?;
    let format = params.get("format").and_then(Value::as_str).unwrap_or("csv");
    if !matches!(format, "csv" | "json") { return Err(bad("format must be csv or json")); }
    let kwh = match params.get("energy_unit").and_then(Value::as_str).unwrap_or("kwh") { "kwh" => true, "wh" => false, _ => return Err(bad("energy_unit must be kwh or wh")) };
    let comma = match params.get("decimal").and_then(Value::as_str).unwrap_or(".") { "." | "point" => false, "," | "comma" => true, _ => return Err(bad("decimal must be \".\" or \",\"")) };
    let separator = parse_separator(params, comma)?;
    let decimals = match params.get("decimals") { None | Some(Value::Null) => 6, Some(v) => v.as_u64().filter(|d| *d <= 12).ok_or_else(|| bad("decimals must be 0 to 12"))? as usize };
    let header = params.get("header").and_then(Value::as_str).unwrap_or("units");
    if !matches!(header, "units" | "names" | "none") { return Err(bad("header must be units, names or none")); }
    let wanted = requested(params, "channels")?;
    let weather_keys = ["ghi_w_m2", "dni_w_m2", "dhi_w_m2", "temp_air_c", "wind_m_s"];
    let all_weather = wanted.as_ref().is_none_or(|k| k.iter().any(|c| c == "all" || weather_keys.contains(&c.as_str())));
    let w = if all_weather { weather(&run) } else { None };
    let keys: Vec<String> = match wanted {
        None => series::DEFAULT_EXPORT.iter().filter(|k| series::values(&run.result, w.as_ref(), k).is_some()).map(|k| (*k).to_string()).collect(),
        Some(list) if list.iter().any(|k| k == "all") => series::available(&run.result, w.as_ref()).into_iter().map(|ch| ch.key).collect(),
        Some(list) => list,
    };
    if keys.is_empty() { return Err(bad("choose at least one channel")); }
    let (stamps, columns) = table(&run, w.as_ref(), &keys, resolution, kwh)?;
    let meta = columns.iter().map(|c| json!({"key": c.channel.key, "label": c.channel.label, "unit": c.unit, "aggregation": c.channel.agg})).collect::<Vec<_>>();
    // Annual figure per column: the sum for energies, the mean for the rest.
    let totals: serde_json::Map<String, Value> = columns.iter().map(|c| {
        let total: f64 = c.values.iter().sum();
        let value = if c.channel.agg == Agg::Mean && resolution != Resolution::Annual { total / c.values.len().max(1) as f64 } else { total };
        (c.channel.key.clone(), json!(value))
    }).collect();
    let content = if format == "json" {
        let rounded = |v: f64| number(v, decimals, false).parse::<f64>().map(Value::from).unwrap_or(Value::Null);
        let cols: Vec<Value> = columns.iter().zip(&meta).map(|(c, m)| { let mut o = m.clone(); o["values"] = Value::Array(c.values.iter().map(|&v| rounded(v)).collect()); o }).collect();
        serde_json::to_string(&json!({"aggregation": resolution.name(), "time_basis": TIME_BASIS, "timestamps": stamps, "columns": cols}))
            .map_err(|x| e("EXPORT", x))?
    } else {
        let sep = separator.to_string();
        let mut text = String::new();
        if params.get("comment_header").and_then(Value::as_bool).unwrap_or(false) {
            text.push_str(&format!("# SolarCraft results · {} · {}\n# {TIME_BASIS}\n", resolution.name(), run.project.name.value));
        }
        let cell = |c: &Column| match header { "units" => format!("{} [{}]", c.channel.key, c.unit), _ => c.channel.key.clone() };
        if header != "none" {
            text.push_str(&std::iter::once("timestamp".to_string()).chain(columns.iter().map(cell)).collect::<Vec<_>>().join(&sep));
            text.push('\n');
        }
        for (row, stamp) in stamps.iter().enumerate() {
            text.push_str(stamp);
            for column in &columns { text.push_str(&sep); text.push_str(&number(column.values[row], decimals, comma)); }
            text.push('\n');
        }
        text
    };
    let mut out = json!({"format": format, "aggregation": resolution.name(), "rows": stamps.len(), "columns": meta, "totals": totals,
        "time_basis": TIME_BASIS, "bytes": content.len(), "inputs_hash": run.result.manifest.inputs_hash});
    match params.get("output").and_then(Value::as_str) {
        Some(file) => { std::fs::write(file, &content).map_err(|x| e("FILE_WRITE", format!("{file}: {x}")))?; out["output"] = json!(file); }
        None => out["content"] = json!(content),
    }
    Ok(out)
}

/// `results_channels`: every hourly channel of the latest run with its unit and aggregation.
pub fn channels(path: &Path) -> Result<Value> {
    let run = load(path)?;
    let w = weather(&run);
    let list: Vec<Value> = series::available(&run.result, w.as_ref()).into_iter()
        .map(|ch| json!({"key": ch.key, "label": ch.label, "unit": ch.unit, "aggregation": ch.agg, "also_kwh": ch.unit == "Wh"})).collect();
    Ok(json!({"channels": list, "default": series::DEFAULT_EXPORT, "time_basis": TIME_BASIS}))
}

/// `results_heatmap`: the 365 × 24 matrix (`grid[day][hour]`, day 0 = 1 January) of one channel.
pub fn heatmap(path: &Path, params: &Value) -> Result<Value> {
    let run = load(path)?;
    let key = params.get("channel").and_then(Value::as_str).unwrap_or("pv_ac");
    let w = weather(&run);
    let channel = series::channel(&run.result, key).ok_or_else(|| bad(format!("unknown channel '{key}' (see results_channels)")))?;
    let values = series::values(&run.result, w.as_ref(), key).ok_or_else(|| bad(format!("channel '{key}' is not available in this run")))?;
    let kwh = match params.get("energy_unit").and_then(Value::as_str).unwrap_or("kwh") { "kwh" => true, "wh" => false, _ => return Err(bad("energy_unit must be kwh or wh")) };
    let convert = kwh && channel.unit == "Wh";
    let grid = series::grid(&run.result, &values, if convert { 1e-3 } else { 1.0 });
    let cells = || grid.iter().flat_map(|day| day.iter().copied());
    let (min, max) = (cells().fold(f64::INFINITY, f64::min), cells().fold(f64::NEG_INFINITY, f64::max));
    let rounded: Vec<Vec<f64>> = grid.iter().map(|day| day.iter().map(|v| (v * 1e6).round() / 1e6).collect()).collect();
    Ok(json!({"channel": key, "label": channel.label, "unit": if convert { "kWh" } else { channel.unit }, "aggregation": channel.agg,
        "days": 365, "hours": 24, "month_start_day": MONTH_START, "min": min, "max": max, "total": cells().sum::<f64>(),
        "grid": rounded, "time_basis": TIME_BASIS, "inputs_hash": run.result.manifest.inputs_hash}))
}

/// Environmental outputs of the latest run for the project's report settings.
pub fn environment(path: &Path) -> Result<Value> {
    let run = load(path)?;
    Ok(serde_json::to_value(solarcraft_report::environment::compute(&run.project, &run.result)).unwrap_or(Value::Null))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn calendar_helpers() {
        assert_eq!(month_day(0), (1, 1));
        assert_eq!(month_day(31), (2, 1));
        assert_eq!(month_day(364), (12, 31));
        assert_eq!(number(1.0 / 3.0, 3, true), "0,333");
        assert_eq!(number(-0.0000001, 3, false), "0.000");
        assert_eq!(number(f64::NAN, 3, false), "");
    }
}
