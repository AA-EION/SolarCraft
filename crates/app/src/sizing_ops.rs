// SPDX-License-Identifier: GPL-3.0-or-later
//! Off-grid sizing assistant: sweep PV size, battery energy and generator size of an islanded project.
use crate::{e, load_weather, open, AppError, Result};
use serde_json::Value;
use solarcraft_engine::sizing::OffgridSpec;
use std::path::Path;

fn bad(m: impl std::fmt::Display) -> AppError { e("INVALID_ARGUMENT", m) }

fn sizes(params: &Value, key: &str, required: bool) -> Result<Vec<f64>> {
    match params.get(key) {
        None | Some(Value::Null) if !required => Ok(vec![]),
        Some(Value::Array(items)) => items.iter().map(|x| x.as_f64().ok_or_else(|| bad(format!("'{key}' must be an array of numbers")))).collect(),
        _ => Err(bad(format!("'{key}' must be an array of numbers"))),
    }
}

/// Sweep the candidate sizes of the project's off-grid design. Parameters: `pv_kwp`, `battery_kwh`
/// (arrays), optional `generator_kva` (array) and `target_lolp` (fraction, default 0.01).
pub fn offgrid_sizing(path: &Path, params: &Value, progress: impl FnMut(f64) -> bool) -> Result<Value> {
    let (s, p) = open(path)?;
    let spec = OffgridSpec {
        pv_kwp: sizes(params, "pv_kwp", true)?, battery_kwh: sizes(params, "battery_kwh", true)?, generator_kva: sizes(params, "generator_kva", false)?,
        target_lolp: match params.get("target_lolp") { None | Some(Value::Null) => 0.01, Some(v) => v.as_f64().ok_or_else(|| bad("'target_lolp' must be a number"))? },
    };
    spec.validate().map_err(bad)?;
    let (weather, hash) = load_weather(&s, &p)?;
    let series = crate::plant_ops::load_series(&s, &solarcraft_model::workflow::Workflow::active(&p))?;
    let result = solarcraft_engine::sizing::offgrid_sizing(&p, &weather, &hash, series.base.as_deref(), &series.islands, &spec, progress)
        .map_err(|x| if x.0 == "cancelled" { e("CANCELLED", x) } else { e("SIZING", x) })?;
    serde_json::to_value(&result).map_err(|x| e("RESULT_ENCODE", x))
}
