// SPDX-License-Identifier: GPL-3.0-or-later
//! I–V and P–V curves (`iv_curves`) of a module, of an array's strings and of each
//! inverter MPPT input, with the project's PV model (single diode, two diode or
//! the PV*SOL-compatible two-diode fit).
//!
//! Conditions: standard test conditions by default; `g_w_m2` and `t_cell_c` set
//! them directly; `hour` (a simulation hour index) or `day_of_year` + `hour_of_day`
//! (local standard time) take them from the run. The run stores module-plane
//! irradiance and cell temperature per hour averaged over the arrays, not the
//! effective irradiance of each array, so an array's effective irradiance is the
//! hourly plane irradiance scaled by that array's monthly effective-to-plane ratio.
//! That is exact for one array and an approximation for several. Curves describe
//! unshaded, uniform strings; strings on one MPPT input are summed at equal voltage
//! with blocking behaviour above their open-circuit voltage (no reverse current).
use crate::{e, open, Result};
use serde_json::{json, Value};
use solarcraft_model::equipment::ModuleSpec;
use solarcraft_model::PvModel;
use solarcraft_pv::diode::{self, DeSotoRef, DiodeParams, TwoDiodeRef};
use std::path::Path;

fn bad(message: impl std::fmt::Display) -> crate::AppError { e("INVALID_ARGUMENT", message) }

/// A module's electrical model under the project's PV model.
#[derive(Clone, Copy)]
pub enum ModuleModel {
    Single(DeSotoRef),
    Two(TwoDiodeRef),
    Empirical(solarcraft_pv::empirical::EmpiricalRef),
}

impl ModuleModel {
    /// Fit the model the simulation uses (the PV*SOL variant falls back to the one-diode model when its fit fails).
    pub fn new(module: &ModuleSpec, model: PvModel) -> Result<(Self, &'static str)> {
        let single = || module.desoto().map(Self::Single).ok_or_else(|| e("MODULE_NOT_FITTED", "The module has no fitted one-diode model."));
        let two = |fit: std::result::Result<TwoDiodeRef, diode::FitError>| fit.map(Self::Two)
            .map_err(|error| e("MODULE_FIT", format!("Module '{} {}' could not be fitted ({error:?}).", module.manufacturer, module.model)));
        Ok(match model {
            PvModel::SingleDiode => (single()?, "single_diode"),
            PvModel::TwoDiode => (two(diode::fit_two_diode(&module.datasheet()))?, "two_diode"),
            PvModel::TwoDiodePvsol => match diode::fit_two_diode_pvsol_module(&module.datasheet(), module.declared_cells(), module.half_cell) {
                Ok(fit) => (Self::Two(fit), "two_diode_pvsol"),
                Err(_) => (single()?, "single_diode (fallback of two_diode_pvsol)"),
            },
            PvModel::PvsolEmpirical => match module.empirical() {
                Some(reference) => (Self::Empirical(reference), "pvsol_empirical"),
                None => (single()?, "single_diode (fallback of pvsol_empirical)"),
            },
        })
    }

    pub fn at(self, irradiance: f64, temperature: f64) -> DiodeParams {
        match self {
            Self::Single(reference) => diode::calcparams_desoto(irradiance, temperature, &reference),
            Self::Two(reference) => reference.at(irradiance, temperature),
            Self::Empirical(reference) => reference.at(irradiance, temperature),
        }
    }
}

type Point = [f64; 3];

/// Points (V, I, P) of `current(v)` for v in 0..=v_max, with the MPP inserted in order.
fn sample(v_max: f64, points: usize, current: &dyn Fn(f64) -> f64, mpp: (f64, f64, f64)) -> Vec<Point> {
    let mut out: Vec<Point> = (0..=points).map(|i| {
        let v = v_max * i as f64 / points as f64;
        let i = current(v).max(0.0);
        [v, i, v * i]
    }).collect();
    if mpp.0 > 0.0 {
        let at = out.partition_point(|p| p[0] < mpp.0);
        out.insert(at, [mpp.0, mpp.1, mpp.2]);
    }
    out
}

/// Maximum power point of a smooth, unimodal-enough curve: dense scan, then golden-section refinement.
fn mpp_numeric(v_max: f64, current: &dyn Fn(f64) -> f64) -> (f64, f64, f64) {
    let power = |v: f64| v * current(v).max(0.0);
    let steps = 2000;
    let best = (0..=steps).map(|i| v_max * i as f64 / steps as f64).enumerate()
        .max_by(|a, b| power(a.1).total_cmp(&power(b.1))).map_or(0, |(i, _)| i);
    let (mut a, mut b) = (v_max * best.saturating_sub(1) as f64 / steps as f64, v_max * (best + 1).min(steps) as f64 / steps as f64);
    let g = (5f64.sqrt() - 1.0) / 2.0;
    for _ in 0..80 {
        let (c, d) = (b - g * (b - a), a + g * (b - a));
        if power(c) > power(d) { b = d } else { a = c }
    }
    let v = 0.5 * (a + b);
    let i = current(v).max(0.0);
    (v, i, v * i)
}

struct Group { series: u32, strings: u32, params: DiodeParams }

impl Group {
    fn new(module: ModuleModel, series: u32, strings: u32, g: f64, t: f64) -> Self {
        Self { series, strings, params: module.at(g, t) }
    }
    fn voc(&self) -> f64 { f64::from(self.series) * self.params.voc() }
    fn current(&self, v: f64) -> f64 {
        if v > self.voc() { return 0.0; }
        f64::from(self.strings) * self.params.current(v / f64::from(self.series)).max(0.0)
    }
}

/// One curve for groups connected in parallel: a single group scales the module's exact MPP.
fn curve(groups: &[Group], points: usize) -> Value {
    let v_max = groups.iter().map(Group::voc).fold(0.0, f64::max);
    if v_max <= 0.0 { return json!({"voc": 0.0, "isc": 0.0, "mpp": {"v": 0.0, "i": 0.0, "p": 0.0}, "points": [[0.0, 0.0, 0.0]]}); }
    let current = |v: f64| groups.iter().map(|g| g.current(v)).sum::<f64>();
    let mpp = match groups {
        [one] => { let (v, i, p) = one.params.mpp(); (v * f64::from(one.series), i * f64::from(one.strings), p * f64::from(one.series) * f64::from(one.strings)) }
        _ => mpp_numeric(v_max, &current),
    };
    json!({"voc": v_max, "isc": current(0.0), "mpp": {"v": mpp.0, "i": mpp.1, "p": mpp.2}, "points": sample(v_max, points, &current, mpp)})
}

struct Conditions { g: f64, t: f64 }

pub fn iv_curves(path: &Path, params: &Value) -> Result<Value> {
    let (store, project) = open(path)?;
    let active = solarcraft_model::workflow::Workflow::active(&project);
    let p = active.as_ref();
    let points = match params.get("points") { None | Some(Value::Null) => 100, Some(v) => v.as_u64().filter(|n| (10..=2000).contains(n)).ok_or_else(|| bad("points must be 10 to 2000"))? as usize };
    let scope = params.get("scope").and_then(Value::as_str).unwrap_or("all");
    if !matches!(scope, "module" | "array" | "mppt" | "all") { return Err(bad("scope must be module, array, mppt or all")); }
    let num = |key: &str| -> Result<Option<f64>> { match params.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => v.as_f64().filter(|x| x.is_finite()).map(Some).ok_or_else(|| bad(format!("{key} must be a number"))) } };
    let (given_g, given_t) = (num("g_w_m2")?, num("t_cell_c")?);
    if given_g.is_some_and(|g| !(0.0..=1500.0).contains(&g)) { return Err(bad("g_w_m2 must be 0 to 1500")); }
    if given_t.is_some_and(|t| !(-60.0..=150.0).contains(&t)) { return Err(bad("t_cell_c must be -60 to 150")); }
    let hour_given = params.get("hour").is_some_and(|v| !v.is_null()) || params.get("day_of_year").is_some_and(|v| !v.is_null());
    let result = if hour_given { Some(crate::current_results(&store, &project)?.ok_or_else(|| e("NO_RESULTS", "No results yet. Run the simulation first."))?) } else { None };
    // Simulation hour of the request.
    let hour = match &result {
        None => None,
        Some(r) => {
            let n = r.hourly.unix_mid.len();
            if let Some(k) = params.get("hour").and_then(Value::as_u64) {
                if k as usize >= n { return Err(bad(format!("hour must be below {n}"))); }
                Some(k as usize)
            } else {
                let day = params.get("day_of_year").and_then(Value::as_u64).filter(|d| (1..=365).contains(d)).ok_or_else(|| bad("day_of_year must be 1 to 365"))? as u32;
                let hod = params.get("hour_of_day").and_then(Value::as_u64).filter(|h| *h < 24).ok_or_else(|| bad("hour_of_day must be 0 to 23"))? as u32;
                let local = (day - 1) * 24 + hod;
                Some((0..n).find(|&k| solarcraft_engine::series::local_hour(r, k) == local).ok_or_else(|| bad("that hour is not in the run"))?)
            }
        }
    };
    let electrical = solarcraft_model::derive::electrical(p);
    // Conditions of an array at the requested hour.
    let conditions = |array_id: &str| -> Conditions {
        let (mut g, mut t) = (1000.0, 25.0);
        if let (Some(r), Some(k)) = (&result, hour) {
            let poa = f64::from(r.hourly.poa_w_m2.get(k).copied().unwrap_or(0.0));
            let month = solarcraft_engine::calendar::local_time(solarcraft_engine::series::local_hour(r, k)).month as usize - 1;
            let ratio = r.array_irradiation.iter().find(|a| a.array_id == array_id).zip(r.monthly.get(month))
                .filter(|(_, m)| m.poa_kwh_m2 > 0.0).map_or(1.0, |(a, m)| a.effective_kwh_m2[month] / m.poa_kwh_m2);
            g = poa * ratio;
            t = f64::from(r.hourly.t_cell_c.get(k).copied().unwrap_or(25.0));
        }
        Conditions { g: given_g.unwrap_or(g), t: given_t.unwrap_or(t) }
    };
    let array_choice = params.get("array");
    let array_index = match array_choice {
        None | Some(Value::Null) => 0,
        Some(Value::Number(n)) => n.as_u64().ok_or_else(|| bad("array must be an index or an id"))? as usize,
        Some(Value::String(id)) => p.arrays.iter().position(|a| a.id == *id).ok_or_else(|| bad(format!("no array '{id}'")))?,
        Some(_) => return Err(bad("array must be an index or an id")),
    };
    let array = p.arrays.get(array_index).ok_or_else(|| bad("no such array"))?;
    let model_name = {
        let spec = p.library.module(&array.module_id.value).ok_or_else(|| e("MODULE_MISSING", "The array's module is missing."))?;
        ModuleModel::new(spec, p.simulation.pv_model)?.1
    };
    let module_of = |array_id: &str| -> Result<(ModuleModel, &ModuleSpec)> {
        let a = p.arrays.iter().find(|a| a.id == array_id).ok_or_else(|| bad("string group refers to a missing array"))?;
        let spec = p.library.module(&a.module_id.value).ok_or_else(|| e("MODULE_MISSING", "The array's module is missing."))?;
        Ok((ModuleModel::new(spec, p.simulation.pv_model)?.0, spec))
    };
    let mut curves = vec![];
    let used_conditions = conditions(&array.id);
    if matches!(scope, "module" | "all") {
        let (m, spec) = module_of(&array.id)?;
        let mut c = curve(&[Group::new(m, 1, 1, used_conditions.g, used_conditions.t)], points);
        if let Some(o) = c.as_object_mut() { o.extend([("kind".into(), json!("module")), ("id".into(), json!(format!("{}:module", array.id))),
            ("label".into(), json!(format!("{} {}", spec.manufacturer, spec.model))), ("array_id".into(), json!(array.id)),
            ("modules_in_series".into(), json!(1)), ("parallel_strings".into(), json!(1))]) }
        curves.push(c);
    }
    if matches!(scope, "array" | "all") {
        // One curve per string length: the strings of equal length are in parallel on the same voltage.
        let mut by_length: std::collections::BTreeMap<u32, u32> = Default::default();
        for g in electrical.inverters.iter().flat_map(|u| u.mppts.iter().flatten()).filter(|g| g.array_id == array.id) {
            *by_length.entry(g.modules_per_string).or_default() += g.strings;
        }
        let (m, _) = module_of(&array.id)?;
        for (series, strings) in by_length {
            let mut c = curve(&[Group::new(m, series, strings, used_conditions.g, used_conditions.t)], points);
            if let Some(o) = c.as_object_mut() { o.extend([("kind".into(), json!("array")), ("id".into(), json!(format!("{}:{series}x{strings}", array.id))),
                ("label".into(), json!(format!("{}: {strings} × {series} modules", array.name.value))), ("array_id".into(), json!(array.id)),
                ("modules_in_series".into(), json!(series)), ("parallel_strings".into(), json!(strings))]) }
            curves.push(c);
        }
    }
    if matches!(scope, "mppt" | "all") {
        for unit in &electrical.inverters {
            let spec = p.library.inverter(&unit.inverter_id);
            for (index, groups) in unit.mppts.iter().enumerate() {
                if groups.is_empty() { continue; }
                let mut parts = vec![];
                for g in groups {
                    let (m, _) = module_of(&g.array_id)?;
                    let c = conditions(&g.array_id);
                    parts.push(Group::new(m, g.modules_per_string, g.strings, c.g, c.t));
                }
                let mut c = curve(&parts, points);
                let window = spec.map(|s| s.input(index));
                if let Some(o) = c.as_object_mut() { o.extend([("kind".into(), json!("mppt")), ("id".into(), json!(format!("{}:mppt{}", unit.id, index + 1))),
                    ("label".into(), json!(format!("{} · MPPT {}", unit.name, index + 1))), ("unit_id".into(), json!(unit.id)), ("mppt".into(), json!(index + 1)),
                    ("strings".into(), json!(groups.iter().map(|g| json!({"array_id": g.array_id, "modules_per_string": g.modules_per_string, "strings": g.strings})).collect::<Vec<_>>())),
                    ("window".into(), window.map_or(Value::Null, |w| json!({"v_min": w.v_min, "v_max": w.v_max, "i_max": w.i_max})))]) }
                curves.push(c);
            }
        }
    }
    let source = if hour.is_some() { "hour" } else if given_g.is_some() || given_t.is_some() { "given" } else { "stc" };
    let mut conditions_out = json!({"source": source, "g_w_m2": used_conditions.g, "t_cell_c": used_conditions.t,
        "note": "Unshaded uniform strings; effective irradiance per array is approximated from the run (see docs)."});
    if let (Some(r), Some(k)) = (&result, hour) {
        let local = solarcraft_engine::series::local_hour(r, k);
        conditions_out["hour_index"] = json!(k);
        conditions_out["day_of_year"] = json!(local / 24 + 1);
        conditions_out["hour_of_day"] = json!(local % 24);
    }
    Ok(json!({"pv_model": model_name, "array_id": array.id, "conditions": conditions_out, "curves": curves}))
}
