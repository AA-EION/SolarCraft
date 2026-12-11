// SPDX-License-Identifier: GPL-3.0-or-later
//! Site climate services: weather file import (TMY3, hourly CSV, PV*SOL WBV, EPW, PVGIS),
//! additional weather years and their yearly simulation, far-horizon import and editing,
//! monthly albedo, and the P50/P90 yield-uncertainty estimate.
use crate::{e, open, save, AppError, Result, WeatherSummary};
use serde::Serialize;
use serde_json::{json, Value};
use solarcraft_engine::uncertainty::{combine_quadrature, exceedance_value, year_stats, z_for_exceedance, YearStats};
use solarcraft_model::climate::{HorizonProfile, UncertaintyInputs, WeatherYearRef};
use solarcraft_model::horizon_import::{parse_horizon, AzimuthConvention, HorizonFormat};
use solarcraft_model::{Project, Site, WeatherRef};
use solarcraft_weather::{CsvOptions, Stamp, TextFormat, Weather};
use std::path::{Path, PathBuf};

fn bad(m: impl std::fmt::Display) -> AppError { e("INVALID_ARGUMENT", m) }

/// Options of a weather file import. Everything has a default, so plain `import_weather`
/// with a file path keeps working; they matter for generic CSV files.
#[derive(Debug, Clone)]
pub struct WeatherImportOptions {
    /// `auto`, `epw`, `pvgis`, `tmy3`, `csv` or `wbv`.
    pub format: String,
    /// UTC offset of generic CSV timestamps (default: the site's standard-time offset).
    pub utc_offset_h: Option<f64>,
    /// What a generic CSV timestamp denotes: `start` (default), `mid` or `end` of the hour.
    pub stamp: Stamp,
    /// Year for CSV files with month/day/hour columns but no year column.
    pub year: Option<i32>,
    /// Explicit year labels for a multi-year import, in file order.
    pub years: Vec<i32>,
}

impl Default for WeatherImportOptions {
    fn default() -> Self { Self { format: "auto".into(), utc_offset_h: None, stamp: Stamp::Start, year: None, years: vec![] } }
}

impl WeatherImportOptions {
    pub fn from_params(params: &Value) -> Result<Self> {
        let mut o = Self::default();
        if let Some(f) = params.get("format") { o.format = f.as_str().ok_or_else(|| bad("'format' must be a string"))?.to_ascii_lowercase(); }
        if let Some(v) = params.get("utc_offset_h").filter(|v| !v.is_null()) { o.utc_offset_h = Some(v.as_f64().ok_or_else(|| bad("'utc_offset_h' must be a number"))?); }
        if let Some(v) = params.get("timestamp").filter(|v| !v.is_null()) {
            o.stamp = v.as_str().and_then(Stamp::parse).ok_or_else(|| bad("'timestamp' must be start, mid or end"))?;
        }
        if let Some(v) = params.get("year").filter(|v| !v.is_null()) { o.year = Some(v.as_i64().ok_or_else(|| bad("'year' must be an integer"))? as i32); }
        if let Some(v) = params.get("years").filter(|v| !v.is_null()) {
            o.years = v.as_array().ok_or_else(|| bad("'years' must be an array of integers"))?.iter()
                .map(|y| y.as_i64().map(|y| y as i32).ok_or_else(|| bad("'years' must be an array of integers"))).collect::<Result<_>>()?;
        }
        if !["auto", "epw", "pvgis", "tmy3", "csv", "dwd", "wbv"].contains(&o.format.as_str()) { return Err(bad("'format' must be auto, epw, pvgis, tmy3, csv, dwd or wbv")); }
        Ok(o)
    }
}

/// Read one weather file into one or more calendar years (several only for a multi-year CSV).
pub fn read_weather_file(file: &Path, site: &Site, o: &WeatherImportOptions) -> Result<Vec<Weather>> {
    let bytes = std::fs::read(file).map_err(|x| e("FILE_READ", format!("{}: {x}", file.display())))?;
    let name = file.display().to_string();
    let parse = |x: solarcraft_weather::WeatherError| e("WEATHER_PARSE", format!("{}: {x}", file.display()));
    let is_wbv = o.format == "wbv" || (o.format == "auto" && (crate::pvsol_import::looks_like_wbv(&bytes)
        || file.extension().is_some_and(|x| x.eq_ignore_ascii_case("wbv"))));
    if is_wbv {
        let label = file.file_stem().map_or_else(String::new, |s| s.to_string_lossy().into_owned());
        return crate::pvsol_import::read_standalone_wbv(&bytes, &label).map(|w| vec![w]).map_err(|x| e("WEATHER_PARSE", x.message));
    }
    let text = String::from_utf8_lossy(&bytes);
    let kind = match o.format.as_str() {
        "epw" => TextFormat::Epw, "pvgis" => TextFormat::PvgisJson, "tmy3" => TextFormat::Tmy3, "csv" => TextFormat::Csv, "dwd" => TextFormat::DwdTry,
        _ => solarcraft_weather::detect_format(&text),
    };
    Ok(match kind {
        TextFormat::PvgisJson => vec![solarcraft_weather::parse_pvgis_tmy(&text, &name).map_err(parse)?],
        TextFormat::Epw => vec![solarcraft_weather::parse_epw(&text, &name).map_err(parse)?],
        TextFormat::Tmy3 => vec![solarcraft_weather::parse_tmy3(&text, &name).map_err(parse)?],
        TextFormat::DwdTry => vec![solarcraft_weather::parse_dwd_try(&text, &name, Some((site.latitude.value, site.longitude.value, site.elevation.value))).map_err(parse)?],
        TextFormat::Csv => {
            let csv = CsvOptions { latitude: site.latitude.value, longitude: site.longitude.value, elevation: site.elevation.value,
                utc_offset_h: o.utc_offset_h.unwrap_or_else(|| site.utc_offset()), stamp: o.stamp, year: o.year };
            solarcraft_weather::parse_generic_csv_years(&text, &name, &csv).map_err(parse)?
        }
    })
}

fn location_warning(w: &Weather, site: &Site) -> Option<String> {
    let (dlat, dlon) = ((w.latitude - site.latitude.value).abs(), (w.longitude - site.longitude.value).abs());
    (w.latitude.is_finite() && w.longitude.is_finite() && (dlat > 0.5 || dlon > 0.5)).then(|| format!(
        "Warning: the weather file is for {:.3}°, {:.3}° but the site is at {:.3}°, {:.3}°.", w.latitude, w.longitude, site.latitude.value, site.longitude.value))
}

/// Import one weather file (any supported format) as the project's weather and run the quality checks.
pub fn import_weather_with(path: &Path, file: &Path, o: &WeatherImportOptions) -> Result<WeatherSummary> {
    let site = open(path)?.1.site;
    let mut weathers = read_weather_file(file, &site, o)?;
    if weathers.len() != 1 {
        return Err(e("WEATHER_PARSE", format!("{} holds {} years; use import_weather_years to attach them as weather years.", file.display(), weathers.len())));
    }
    let w = weathers.remove(0);
    let warning = location_warning(&w, &site);
    let mut summary = crate::attach_weather(path, w)?;
    summary.notes.extend(warning);
    Ok(summary)
}

/// Attach additional weather years (several files, or one multi-year CSV) for inter-annual variability.
/// The default single-year run is unaffected.
pub fn import_weather_years(path: &Path, sources: &[PathBuf], o: &WeatherImportOptions, replace: bool) -> Result<Value> {
    if sources.is_empty() { return Err(bad("'sources' needs at least one weather file")); }
    let (mut s, mut p) = open(path)?;
    let mut weathers = vec![];
    for file in sources { weathers.extend(read_weather_file(file, &p.site, o)?); }
    if !o.years.is_empty() && o.years.len() != weathers.len() {
        return Err(bad(format!("'years' has {} labels but {} weather years were read", o.years.len(), weathers.len())));
    }
    let labels: Vec<i32> = if o.years.is_empty() { weathers.iter().map(solarcraft_weather::weather_year).collect() } else { o.years.clone() };
    if let Some(dup) = labels.iter().enumerate().find(|(i, y)| labels[..*i].contains(y)).map(|(_, y)| *y) {
        return Err(e("WEATHER_PARSE", format!("Two of the files are labelled year {dup}; pass distinct 'years' labels.")));
    }
    if replace { p.weather_years.clear(); }
    let mut report = vec![];
    for (w, year) in weathers.into_iter().zip(labels) {
        let qc = solarcraft_weather::quality_check(&w);
        let bytes = serde_json::to_vec(&w).map_err(|x| e("WEATHER_ENCODE", x))?;
        let hash = s.put_blob("weather", "application/vnd.solarcraft.weather+json", &bytes).map_err(|x| e("PROJECT_SAVE", x))?;
        let summary = format!("{} — {:.0} kWh/m²·yr GHI, {} h", w.provenance.dataset, qc.annual_ghi_kwh_m2, qc.hours);
        p.weather_years.retain(|r| r.year != year);
        p.weather_years.push(WeatherYearRef { year, hash: hash.clone(), provider: w.provenance.provider.clone(), summary });
        let mut notes = w.provenance.notes.clone();
        notes.extend(location_warning(&w, &p.site));
        report.push(json!({"year": year, "hash": hash, "provider": w.provenance.provider, "qc": qc, "notes": notes}));
    }
    p.weather_years.sort_by_key(|r| r.year);
    save(&mut s, &p, &format!("weather years {}", p.weather_years.iter().map(|r| r.year.to_string()).collect::<Vec<_>>().join(", ")))?;
    Ok(json!({"imported": report, "weather_years": p.weather_years}))
}

#[derive(Debug, Clone, Serialize, serde::Deserialize)]
pub struct YearResult {
    pub year: i32,
    pub primary: bool,
    pub ac_kwh: f64,
    pub specific_yield_kwh_kwp: f64,
    pub ghi_kwh_m2: f64,
    pub poa_kwh_m2: f64,
    pub performance_ratio: f64,
}

#[derive(Debug, Clone, Serialize, serde::Deserialize)]
pub struct MultiYear {
    pub dc_kwp: f64,
    pub years: Vec<YearResult>,
    pub ac_kwh: YearStats,
    pub specific_yield_kwh_kwp: YearStats,
    pub ghi_kwh_m2: YearStats,
    pub poa_kwh_m2: YearStats,
}

fn multi_year_kind(p: &Project, include_primary: bool) -> String {
    let mut key_project = p.clone();
    key_project.weather = None;
    let hashes = p.weather_years.iter().map(|r| r.hash.as_str()).collect::<Vec<_>>().join(",");
    let primary = if include_primary { p.weather.as_ref().map_or("", |w| w.hash.as_str()) } else { "" };
    format!("multiyear:{}", solarcraft_engine::inputs_hash(&key_project, &format!("{hashes}|{primary}")))
}

fn weather_blob(s: &solarcraft_store::Store, hash: &str) -> Result<Weather> {
    let bytes = s.get_blob(hash).map_err(|x| e("PROJECT_LOAD", x))?.ok_or_else(|| e("WEATHER_MISSING", "a weather year is missing from the project file"))?;
    serde_json::from_slice(&bytes).map_err(|x| e("WEATHER_DECODE", x))
}

/// Simulate every attached weather year (and optionally the primary weather) with the current design.
pub fn simulate_years(path: &Path, include_primary: bool, mut progress: impl FnMut(f64) -> bool) -> Result<MultiYear> {
    let (mut s, p) = open(path)?;
    let mut jobs: Vec<(i32, bool, WeatherRef)> = p.weather_years.iter().map(|r| (r.year, false, WeatherRef { hash: r.hash.clone(), provider: r.provider.clone(), summary: r.summary.clone() })).collect();
    if include_primary {
        let primary = p.weather.clone().ok_or_else(|| e("WEATHER_MISSING", "No primary weather data to include."))?;
        let year = solarcraft_weather::weather_year(&weather_blob(&s, &primary.hash)?);
        jobs.push((year, true, primary));
    }
    if jobs.is_empty() { return Err(e("NO_WEATHER_YEARS", "No weather years attached; use import_weather_years first.")); }
    let active = solarcraft_model::workflow::Workflow::active(&p);
    let series = crate::plant_ops::load_series(&s, &active)?;
    let count = jobs.len() as f64;
    let mut years = vec![];
    let mut dc_kwp = 0.0;
    for (index, (year, primary, weather_ref)) in jobs.into_iter().enumerate() {
        let w = weather_blob(&s, &weather_ref.hash)?;
        let mut design = p.clone();
        design.weather = Some(weather_ref.clone());
        let base = index as f64;
        let r = solarcraft_engine::simulate_with_load_profiles(&design, &w, &weather_ref.hash, series.base.as_deref(), &series.islands, &series.consumers,
            |f| progress((base + f) / count)).map_err(|x| if x.0 == "cancelled" { e("CANCELLED", x) } else { e("SIMULATION", format!("year {year}: {x}")) })?;
        dc_kwp = r.annual.dc_kwp;
        years.push(YearResult { year, primary, ac_kwh: r.annual.ac_kwh, specific_yield_kwh_kwp: r.annual.specific_yield_kwh_kwp,
            ghi_kwh_m2: r.annual.ghi_kwh_m2, poa_kwh_m2: r.annual.poa_kwh_m2, performance_ratio: r.annual.performance_ratio });
    }
    years.sort_by_key(|y| y.year);
    let column = |f: fn(&YearResult) -> f64| years.iter().map(f).collect::<Vec<_>>();
    let stats = |values: Vec<f64>| year_stats(&values).ok_or_else(|| e("SIMULATION", "a weather year produced a non-finite annual value"));
    let result = MultiYear { dc_kwp, ac_kwh: stats(column(|y| y.ac_kwh))?, specific_yield_kwh_kwp: stats(column(|y| y.specific_yield_kwh_kwp))?,
        ghi_kwh_m2: stats(column(|y| y.ghi_kwh_m2))?, poa_kwh_m2: stats(column(|y| y.poa_kwh_m2))?, years };
    let bytes = serde_json::to_vec(&result).map_err(|x| e("RESULT_ENCODE", x))?;
    s.put_blob(&multi_year_kind(&p, include_primary), "application/vnd.solarcraft.multiyear+json", &bytes).map_err(|x| e("PROJECT_SAVE", x))?;
    Ok(result)
}

fn cached_multi_year(path: &Path) -> Result<MultiYear> {
    let (s, p) = open(path)?;
    if let Some((_, bytes)) = s.latest_blob(&multi_year_kind(&p, false)).map_err(|x| e("PROJECT_LOAD", x))? {
        if let Ok(found) = serde_json::from_slice(&bytes) { return Ok(found); }
    }
    drop(s);
    simulate_years(path, false, |_| true)
}

fn number_param(params: &Value, key: &str) -> Result<Option<f64>> {
    match params.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => v.as_f64().filter(|x| x.is_finite()).map(Some).ok_or_else(|| bad(format!("'{key}' must be a number"))),
    }
}

/// P50/P90/P99 (any Pxx) annual yield. See `solarcraft_engine::uncertainty` for the method.
///
/// Params: `exceedance_pct` (default `[50, 90, 99]`), `basis` (`auto`, `primary`, `multi_year`),
/// `iav_sigma_pct`, `years_averaged`, `weather_data_pct`, `transposition_pct`, `pv_model_pct`,
/// `soiling_pct`, `other_pct` (each overrides the project's `/uncertainty` section for this call).
pub fn yield_uncertainty(path: &Path, params: &Value) -> Result<Value> {
    let (s, p) = open(path)?;
    let mut inputs = p.uncertainty.clone().unwrap_or_default();
    if let Some(v) = params.get("iav_sigma_pct") { inputs.iav_sigma_pct = if v.is_null() { None } else { number_param(params, "iav_sigma_pct")? }; }
    if let Some(v) = params.get("years_averaged") {
        inputs.years_averaged = v.as_u64().filter(|n| *n >= 1 && *n <= u64::from(u32::MAX)).ok_or_else(|| bad("'years_averaged' must be an integer of at least 1"))? as u32;
    }
    for (key, slot) in [("weather_data_pct", &mut inputs.weather_data_pct), ("transposition_pct", &mut inputs.transposition_pct),
        ("pv_model_pct", &mut inputs.pv_model_pct), ("soiling_pct", &mut inputs.soiling_pct), ("other_pct", &mut inputs.other_pct)] {
        if let Some(v) = number_param(params, key)? { *slot = v; }
    }
    if !inputs.valid() { return Err(bad("Uncertainty components must be between 0 and 100 % and 'years_averaged' at least 1.")); }
    let mut levels: Vec<f64> = match params.get("exceedance_pct") {
        None | Some(Value::Null) => vec![50.0, 90.0, 99.0],
        Some(v) => v.as_array().ok_or_else(|| bad("'exceedance_pct' must be an array of numbers"))?.iter()
            .map(|x| x.as_f64().ok_or_else(|| bad("'exceedance_pct' must be an array of numbers"))).collect::<Result<_>>()?,
    };
    if levels.iter().any(|l| z_for_exceedance(*l).is_none()) { return Err(bad("Each exceedance level must be strictly between 0 and 100.")); }
    if !levels.contains(&50.0) { levels.insert(0, 50.0); }
    levels.sort_by(f64::total_cmp);
    levels.dedup();

    let basis = params.get("basis").and_then(Value::as_str).unwrap_or("auto");
    if !["auto", "primary", "multi_year"].contains(&basis) { return Err(bad("'basis' must be auto, primary or multi_year")); }
    let multi = if basis == "primary" || p.weather_years.len() < 2 { None } else { Some(cached_multi_year(path)?) };
    if basis == "multi_year" && multi.is_none() { return Err(e("NO_WEATHER_YEARS", "The multi-year basis needs at least two attached weather years (import_weather_years).")); }
    let (p50, dc_kwp, p50_source) = match &multi {
        Some(m) => (m.ac_kwh.mean, m.dc_kwp, format!("mean of {} simulated weather years", m.years.len())),
        None => {
            let r = crate::current_results(&s, &p)?.ok_or_else(|| e("NO_RESULTS", "Run the simulation for the current design first."))?;
            (r.annual.ac_kwh, r.annual.dc_kwp, "primary weather simulation".to_string())
        }
    };
    let (iav_pct, iav_source) = match (&multi, inputs.iav_sigma_pct) {
        (Some(m), _) => (m.ac_kwh.std_dev_pct, "multi_year"),
        (None, Some(v)) => (v, "user"),
        (None, None) => (UncertaintyInputs::DEFAULT_IAV_PCT, "default"),
    };
    let iav_effective = iav_pct / f64::from(inputs.years_averaged).sqrt();
    let components = inputs.components();
    let mut parts = vec![iav_effective];
    parts.extend(components.iter().map(|(_, v)| *v));
    let total = combine_quadrature(&parts);
    let exceedance: Vec<Value> = levels.iter().map(|&l| {
        let value = exceedance_value(p50, total, l).unwrap_or(0.0);
        json!({"p": l, "z": z_for_exceedance(l), "ac_kwh": value, "specific_yield_kwh_kwp": if dc_kwp > 0.0 { value / dc_kwp } else { 0.0 },
            "ratio_to_p50": if p50 > 0.0 { value / p50 } else { 0.0 }})
    }).collect();
    let mut notes = vec!["Component defaults are generic planning values; replace them with values from your weather provider and model validation."];
    if iav_source == "default" { notes.push("No multi-year weather and no inter-annual σ entered: the default inter-annual σ was used."); }
    let result = json!({
        "method": "Normal distribution: Pxx = P50 · (1 − z_xx · σ_total); σ_total is the quadrature sum of inter-annual variability (σ_iav / √N for an N-year average) and the listed components.",
        "p50_source": p50_source,
        "p50_ac_kwh": p50,
        "dc_kwp": dc_kwp,
        "sigma": {
            "iav_pct": iav_pct, "iav_source": iav_source, "years_averaged": inputs.years_averaged, "iav_effective_pct": iav_effective,
            "components_pct": components.iter().map(|(name, v)| json!({"name": name, "pct": v})).collect::<Vec<_>>(),
            "total_pct": total,
        },
        "exceedance": exceedance,
        "multi_year": multi,
        "inputs": inputs,
        "notes": notes,
    });
    drop(s);
    let (mut store, _) = open(path)?;
    let bytes = serde_json::to_vec(&result).map_err(|x| e("RESULT_ENCODE", x))?;
    store.put_blob("yield_uncertainty", "application/vnd.solarcraft.yield-uncertainty+json", &bytes).map_err(|x| e("PROJECT_SAVE", x))?;
    Ok(result)
}

fn horizon_json(h: &HorizonProfile) -> Value {
    json!({"source": h.source, "points": h.points, "point_count": h.points.len(),
        "max_elevation_deg": h.points.iter().map(|p| p[1]).fold(0.0, f64::max)})
}

/// Import a horizon profile from a text file and store it as the site horizon.
pub fn import_horizon(path: &Path, source: &Path, format: &str, convention: &str, label: Option<&str>) -> Result<Value> {
    let format = HorizonFormat::parse(format).ok_or_else(|| bad("'format' must be auto, csv, pvsyst_hor or two_column"))?;
    let convention = AzimuthConvention::parse(convention).ok_or_else(|| bad("'azimuth_convention' must be auto, north or south"))?;
    let bytes = std::fs::read(source).map_err(|x| e("FILE_READ", format!("{}: {x}", source.display())))?;
    let parsed = parse_horizon(&String::from_utf8_lossy(&bytes), format, convention).map_err(|m| e("HORIZON_PARSE", format!("{}: {m}", source.display())))?;
    let name = label.map(String::from).unwrap_or_else(|| source.file_name().map_or_else(|| "imported".into(), |n| n.to_string_lossy().into_owned()));
    let profile = HorizonProfile::new(name, parsed.points).map_err(|m| e("HORIZON_PARSE", m))?;
    let (mut s, mut p) = open(path)?;
    p.site.horizon = Some(profile.clone());
    save(&mut s, &p, "import horizon")?;
    Ok(json!({"horizon": horizon_json(&profile), "notes": parsed.notes, "issues": solarcraft_model::validate::validate(&p)}))
}

/// Set the site horizon from `[azimuth, elevation]` points (compass degrees), or clear it with `None`.
pub fn set_horizon(path: &Path, points: Option<Vec<[f64; 2]>>, source: &str) -> Result<Value> {
    let profile = points.map(|points| HorizonProfile::new(source, points)).transpose().map_err(|m| e("INVALID_VALUE", m))?;
    let (mut s, mut p) = open(path)?;
    p.site.horizon = profile.clone();
    save(&mut s, &p, if profile.is_some() { "set horizon" } else { "clear horizon" })?;
    Ok(json!({"horizon": profile.as_ref().map(horizon_json), "issues": solarcraft_model::validate::validate(&p)}))
}

/// Set the site horizon from a line traced on a calibrated panorama photo (SITE-011).
pub fn horizon_from_photo(path: &Path, trace_px: &[[f64; 2]], calibration: &solarcraft_model::horizon_import::PhotoCalibration, label: Option<&str>) -> Result<Value> {
    let parsed = solarcraft_model::horizon_import::horizon_from_photo(trace_px, calibration).map_err(|m| e("HORIZON_PARSE", m))?;
    let profile = HorizonProfile::new(label.unwrap_or("photo"), parsed.points).map_err(|m| e("HORIZON_PARSE", m))?;
    let (mut s, mut p) = open(path)?;
    p.site.horizon = Some(profile.clone());
    save(&mut s, &p, "horizon from photo")?;
    Ok(json!({"horizon": horizon_json(&profile), "notes": parsed.notes, "issues": solarcraft_model::validate::validate(&p)}))
}

/// Set twelve monthly albedo values (January first), or clear them to return to the fixed albedo.
pub fn set_albedo_monthly(path: &Path, values: Option<[f64; 12]>) -> Result<Value> {
    if values.is_some_and(|v| v.iter().any(|a| !(0.0..=1.0).contains(a))) { return Err(e("INVALID_VALUE", "Every monthly albedo must be between 0 and 1.")); }
    let (mut s, mut p) = open(path)?;
    p.site.albedo_monthly = values;
    save(&mut s, &p, if values.is_some() { "set monthly albedo" } else { "clear monthly albedo" })?;
    Ok(json!({"albedo": p.site.albedo.value, "albedo_monthly": p.site.albedo_monthly, "issues": solarcraft_model::validate::validate(&p)}))
}
