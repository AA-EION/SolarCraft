// SPDX-License-Identifier: GPL-3.0-or-later
//! Weather correction workflow (SITE-008): editable monthly GHI targets, a temperature offset and an albedo
//! override applied as a recorded, reversible transformation, and the provider mismatch table of two datasets.
//!
//! The source weather stays in the project file; the corrected series is stored beside it and the project's
//! weather reference points at it. `weather_correction_revert` points back. Editing a correction recomputes it
//! from the source, so corrections never stack.
use crate::{e, load_weather, open, save, AppError, Result};
use serde_json::{json, Value};
use solarcraft_model::climate::WeatherCorrection;
use solarcraft_model::{Field, Project, WeatherRef};
use solarcraft_weather::correction::{self, CorrectionSpec};
use solarcraft_weather::Weather;
use std::path::Path;

fn bad(m: impl std::fmt::Display) -> AppError { e("INVALID_ARGUMENT", m) }

fn now() -> i64 { std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0) }

fn weather_ref(hash: String, w: &Weather) -> WeatherRef {
    let qc = solarcraft_weather::quality_check(w);
    WeatherRef { hash, provider: w.provenance.provider.clone(), summary: format!("{} — {:.0} kWh/m²·yr GHI, {} h", w.provenance.dataset, qc.annual_ghi_kwh_m2, qc.hours) }
}

fn read_blob(s: &solarcraft_store::Store, hash: &str) -> Result<Weather> {
    let bytes = s.get_blob(hash).map_err(|x| e("PROJECT_LOAD", x))?.ok_or_else(|| e("WEATHER_MISSING", "weather blob missing from project file"))?;
    serde_json::from_slice(&bytes).map_err(|x| e("WEATHER_DECODE", x))
}

fn parse_spec(params: &Value) -> Result<CorrectionSpec> {
    let mut spec = CorrectionSpec::default();
    if let Some(v) = params.get("ghi_monthly_kwh_m2").filter(|v| !v.is_null()) {
        let list: Vec<Option<f64>> = serde_json::from_value(v.clone()).map_err(|x| bad(format!("ghi_monthly_kwh_m2: {x}")))?;
        let months: [Option<f64>; 12] = list.try_into().map_err(|_| bad("ghi_monthly_kwh_m2 needs 12 values (null keeps a month)"))?;
        spec.ghi_monthly_kwh_m2 = Some(months);
    }
    if let Some(v) = params.get("temperature_offset_c").filter(|v| !v.is_null()) { spec.temperature_offset_c = v.as_f64().ok_or_else(|| bad("temperature_offset_c must be a number"))?; }
    if let Some(v) = params.get("albedo").filter(|v| !v.is_null()) { spec.albedo = Some(v.as_f64().ok_or_else(|| bad("albedo must be a number"))?); }
    spec.validate().map_err(bad)?;
    Ok(spec)
}

fn table(before: &[f64; 12], after: &[f64; 12], factors: &[f64; 12]) -> Vec<Value> {
    (0..12).map(|m| json!({"month": m + 1, "ghi_before_kwh_m2": before[m], "ghi_after_kwh_m2": after[m], "factor": factors[m]})).collect()
}

/// The weather a correction starts from: the recorded original when the project is already corrected.
fn source_ref(p: &Project) -> Result<WeatherRef> {
    match &p.weather_correction { Some(c) => Ok(c.original.clone()), None => p.weather.clone().ok_or_else(|| e("WEATHER_MISSING", "No weather data. Fetch PVGIS data or import a weather file.")) }
}

/// `weather_correct`: `ghi_monthly_kwh_m2` (12 target sums, null keeps a month), `temperature_offset_c`, `albedo`,
/// `preview` (default false). A new correction replaces the previous one and always starts from the source series.
pub fn correct(path: &Path, params: &Value) -> Result<Value> {
    let spec = parse_spec(params)?;
    if spec.is_empty() { return Err(bad("Give at least one of ghi_monthly_kwh_m2, temperature_offset_c or albedo. Use weather_correction_revert to remove a correction.")); }
    let preview = params.get("preview").and_then(Value::as_bool).unwrap_or(false);
    let (mut s, mut p) = open(path)?;
    let original = source_ref(&p)?;
    let source = read_blob(&s, &original.hash)?;
    let offset = p.site.utc_offset();
    let (corrected, applied) = correction::apply(&source, &spec, offset).map_err(bad)?;
    let months = table(&applied.ghi_before_kwh_m2, &applied.ghi_after_kwh_m2, &applied.ghi_factors);
    let albedo_before = p.weather_correction.as_ref().and_then(|c| c.previous_albedo.clone()).unwrap_or_else(|| p.site.albedo.clone());
    if preview {
        return Ok(json!({"preview": true, "months": months, "temperature_offset_c": spec.temperature_offset_c, "albedo": {"before": albedo_before.value, "after": spec.albedo.unwrap_or(albedo_before.value)},
            "provenance_notes": corrected.provenance.notes}));
    }
    let bytes = serde_json::to_vec(&corrected).map_err(|x| e("WEATHER_ENCODE", x))?;
    let hash = s.put_blob("weather", "application/vnd.solarcraft.weather+json", &bytes).map_err(|x| e("PROJECT_SAVE", x))?;
    let wref = weather_ref(hash, &corrected);
    // The albedo override is remembered (value and origin) so a revert restores it.
    let previous_albedo = albedo_before.clone();
    match spec.albedo { Some(a) => p.site.albedo = Field::user(a), None => p.site.albedo = albedo_before.clone() }
    p.weather = Some(wref.clone());
    p.weather_correction = Some(WeatherCorrection {
        ghi_monthly_kwh_m2: spec.ghi_monthly_kwh_m2, temperature_offset_c: spec.temperature_offset_c, albedo: spec.albedo, ghi_factors: applied.ghi_factors,
        original, previous_albedo: spec.albedo.is_some().then_some(previous_albedo), applied_unix: now(),
    });
    save(&mut s, &p, "weather correction")?;
    Ok(json!({"applied": true, "weather": wref, "months": months, "temperature_offset_c": spec.temperature_offset_c, "albedo": spec.albedo,
        "original": p.weather_correction.as_ref().map(|c| &c.original), "note": "Results from before the correction are stale; run the simulation again."}))
}

/// `weather_correction_get`: the recorded correction and a table of the source and current monthly GHI, or `null`.
pub fn get(path: &Path) -> Result<Value> {
    let (s, p) = open(path)?;
    let Some(c) = &p.weather_correction else { return Ok(json!({"corrected": false})) };
    let (w, _) = load_weather(&s, &p)?;
    let source = read_blob(&s, &c.original.hash)?;
    let offset = p.site.utc_offset();
    let (before, _) = correction::monthly(&source, offset);
    let (after, _) = correction::monthly(&w, offset);
    Ok(json!({"corrected": true, "correction": c, "months": table(&before, &after, &c.ghi_factors), "provenance_notes": w.provenance.notes}))
}

/// `weather_correction_revert`: point the project back to the source weather and restore the albedo.
pub fn revert(path: &Path) -> Result<Value> {
    let (mut s, mut p) = open(path)?;
    let Some(c) = p.weather_correction.take() else { return Err(e("NO_CORRECTION", "The weather has no recorded correction.")) };
    if let Some(a) = c.previous_albedo { p.site.albedo = a; }
    p.weather = Some(c.original.clone());
    save(&mut s, &p, "revert weather correction")?;
    Ok(json!({"reverted": true, "weather": c.original}))
}

/// `weather_compare`: monthly GHI and temperature of the project's source weather against `source` (an imported file, any
/// supported format), or of `source` against `other_source`. `threshold_pct` (default 5) flags months.
pub fn compare(path: &Path, params: &Value) -> Result<Value> {
    let src = |k: &str| params.get(k).and_then(Value::as_str).map(std::path::PathBuf::from);
    let source = src("source").ok_or_else(|| bad("missing parameter 'source'"))?;
    let threshold = params.get("threshold_pct").and_then(Value::as_f64).unwrap_or(5.0);
    if !threshold.is_finite() || threshold <= 0.0 || threshold > 100.0 { return Err(bad("threshold_pct must be between 0 and 100")); }
    let (s, p) = open(path)?;
    let options = crate::climate_ops::WeatherImportOptions::default();
    let read = |f: &Path| -> Result<Weather> {
        let mut all = crate::climate_ops::read_weather_file(f, &p.site, &options)?;
        if all.len() != 1 { return Err(e("WEATHER_PARSE", format!("{} holds {} years; compare one year at a time.", f.display(), all.len()))); }
        Ok(all.remove(0))
    };
    let (a, label_a) = match src("other_source") {
        Some(other) => (read(&other)?, other.display().to_string()),
        None => { let r = source_ref(&p)?; (read_blob(&s, &r.hash)?, format!("project weather ({})", r.provider)) }
    };
    let b = read(&source)?;
    let result = correction::compare(&a, &b, p.site.utc_offset(), threshold);
    let mut out = serde_json::to_value(&result).map_err(|x| e("RESULT_ENCODE", x))?;
    out["a"] = json!({"label": label_a, "provider": a.provenance.provider});
    out["b"] = json!({"label": source.display().to_string(), "provider": b.provenance.provider});
    Ok(out)
}
