// SPDX-License-Identifier: GPL-3.0-or-later
//! Design validation. Each issue has a stable code, severity and field pointer
//! so the UI, CLI and MCP report the same thing.
use crate::derive::{cold_open_circuit_voltage, module_voltages, T_CELL_MAX, T_CELL_MIN};
use crate::Project;
use serde::Serialize;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Severity { Error, Warning, Info }

#[derive(Debug, Clone, Serialize)]
pub struct Issue { pub code: &'static str, pub severity: Severity, pub pointer: String, pub message: String }

pub fn validate(p: &Project) -> Vec<Issue> {
    let active = crate::workflow::Workflow::active(p);
    validate_active(&active)
}

pub fn validate_active(p: &Project) -> Vec<Issue> {
    let mut v = vec![];
    let mut push = |code, severity, pointer: String, message: String| v.push(Issue { code, severity, pointer, message });
    if !(-90.0..=90.0).contains(&p.site.latitude.value) { push("SITE_LAT_RANGE", Severity::Error, "/site/latitude".into(), "Latitude must be between −90 and 90°.".into()); }
    if !(-180.0..=180.0).contains(&p.site.longitude.value) { push("SITE_LON_RANGE", Severity::Error, "/site/longitude".into(), "Longitude must be between −180 and 180°.".into()); }
    if !(0.0..=1.0).contains(&p.site.albedo.value) { push("SITE_ALBEDO_RANGE", Severity::Error, "/site/albedo".into(), "Albedo must be between 0 and 1.".into()); }
    if p.site.albedo_monthly.is_some_and(|m| m.iter().any(|v| !(0.0..=1.0).contains(v))) {
        push("SITE_ALBEDO_MONTHLY_RANGE", Severity::Error, "/site/albedo_monthly".into(), "Every monthly albedo must be between 0 and 1.".into());
    }
    if let Some(h) = &p.site.horizon {
        if let Err(m) = crate::climate::HorizonProfile::validate_points(&h.points) {
            push("SITE_HORIZON_INVALID", Severity::Error, "/site/horizon".into(), m);
        }
    }
    if p.uncertainty.as_ref().is_some_and(|u| !u.valid()) {
        push("UNCERTAINTY_RANGE", Severity::Error, "/uncertainty".into(), "Uncertainty components must be between 0 and 100 % and the number of averaged years at least 1.".into());
    }
    if p.weather.is_none() { push("WEATHER_MISSING", Severity::Error, "/weather".into(), "No weather data. Fetch PVGIS data or import a weather file.".into()); }
    if p.simulation.spectral_loss_fraction.is_some_and(|loss| !(0.0..1.0).contains(&loss)) {
        push("SPECTRAL_LOSS", Severity::Error, "/simulation/spectral_loss_fraction".into(),
            "Spectral irradiance loss must be at least zero and below 100%.".into());
    }
    if p.simulation.cold_voltage_temperature_c.is_some_and(|t| !(-100.0..=25.0).contains(&t)) {
        push("COLD_VOLTAGE_TEMPERATURE", Severity::Error, "/simulation/cold_voltage_temperature_c".into(),
            "Cold voltage test temperature must be between −100 and 25 °C.".into());
    }
    if let Err(m) = p.simulation.iam.validate() { push("IAM_MODEL_INVALID", Severity::Error, "/simulation/iam".into(), m); }
    if let Err(m) = p.simulation.cell_temperature.validate() { push("CELL_TEMPERATURE_MODEL_INVALID", Severity::Error, "/simulation/cell_temperature".into(), m); }
    if p.simulation.thermal_time_constant_min.is_some_and(|t| !(t.is_finite() && t > 0.0 && t <= 1440.0)) {
        push("THERMAL_TIME_CONSTANT", Severity::Error, "/simulation/thermal_time_constant_min".into(), "The thermal time constant must be above 0 and at most 1440 minutes.".into());
    }
    if p.losses.soiling_monthly_pct.is_some_and(|m| m.iter().any(|v| !v.is_finite() || !(0.0..100.0).contains(v))) {
        push("SOILING_MONTHLY_RANGE", Severity::Error, "/losses/soiling_monthly_pct".into(), "Monthly soiling must be at least 0 and below 100 %.".into());
    }
    if let Some(Err(m)) = p.simulation.sub_hourly.as_ref().map(crate::simmodels::SubHourly::validate) { push("SUB_HOURLY_INVALID", Severity::Error, "/simulation/sub_hourly".into(), m); }
    if let Some(Err(m)) = p.simulation.lifetime.as_ref().map(crate::simmodels::Lifetime::validate) { push("LIFETIME_INVALID", Severity::Error, "/simulation/lifetime".into(), m); }
    if let Some(Err(m)) = p.simulation.snow.as_ref().map(crate::simmodels::Snow::validate) { push("SNOW_INVALID", Severity::Error, "/simulation/snow".into(), m); }
    if let Some(Err(m)) = p.simulation.soiling_rain.as_ref().map(crate::simmodels::RainSoiling::validate) { push("SOILING_RAIN_INVALID", Severity::Error, "/simulation/soiling_rain".into(), m); }
    let archived_arrays = p.arrays.iter().any(|a| a.archived_shading.is_some());
    let archived_counts = archived_arrays.then(|| crate::derive::modules_by_array(&crate::derive::electrical(p)));
    for (i, a) in p.arrays.iter().enumerate() {
        let base = format!("/arrays/{i}");
        if !(0.0..=90.0).contains(&a.tilt.value) { push("ARRAY_TILT_RANGE", Severity::Error, format!("{base}/tilt"), "Tilt must be between 0 and 90°.".into()); }
        if !(0.0..360.0).contains(&a.azimuth.value) { push("ARRAY_AZIMUTH_RANGE", Severity::Error, format!("{base}/azimuth"), "Azimuth must be in [0, 360)°, clockwise from north.".into()); }
        if let Some(tracker) = a.tracking {
            if !tracker.valid() {
                push("ARRAY_TRACKING", Severity::Error, format!("{base}/tracking"), "Check the tracker axis, travel and ground coverage values.".into());
            }
            if a.roof.is_some() || p.scene.as_ref().is_some_and(|scene| scene.fields.iter().any(|field| field.array_id.as_deref() == Some(a.id.as_str()))) {
                push("TRACKER_STATIC_GEOMETRY", Severity::Warning, format!("{base}/tracking"), "The tracker moves during simulation. Fixed roof and scene shading are skipped for this array.".into());
            }
        }
        if a.site_shade.as_ref().is_some_and(|shade| !shade.valid()) {
            push("SITE_SHADE_INVALID", Severity::Error, format!("{base}/site_shade"),
                "Site shading needs a loss fraction between zero and one or 360 horizon angles between 0 and 90°.".into());
        }
        if a.archived_module_mounting.is_some_and(|code| code > 5) {
            push("ARCHIVED_MODULE_MOUNTING", Severity::Error, format!("{base}/archived_module_mounting"),
                "The saved mounting class must be between 0 and 5.".into());
        }
        if a.archived_diode_loss_fraction.is_some_and(|loss| !(0.0..1.0).contains(&loss)) {
            push("ARCHIVED_DIODE_LOSS", Severity::Error, format!("{base}/archived_diode_loss_fraction"),
                "The saved diode voltage loss must be at least zero and below one.".into());
        }
        if let Some(rows) = a.bifacial_rows {
            // Single-axis tracker rows turn flat, so the pitch must hold the full slant width.
            let single_axis = matches!(a.tracking, Some(crate::tracking::Tracker::SingleAxis { .. }));
            if !rows.valid(if single_axis { 0.0 } else { a.tilt.value }) || (single_axis && !rows.valid(a.tilt.value)) {
                push("BIFACIAL_ROWS_INVALID", Severity::Error, format!("{base}/bifacial_rows"),
                    "Bifacial rows require valid geometry and pitch at least as large as the projected row width (the full width for single-axis trackers).".into());
            } else if a.tracking.is_some() && !single_axis {
                push("BIFACIAL_ROWS_TRACKING", Severity::Warning, format!("{base}/bifacial_rows"),
                    "The independent rear irradiance model covers fixed rows and single-axis trackers. Rear irradiance for this dual-axis tracker is omitted.".into());
            }
        }
        if let Some(rows) = a.row_shading {
            if !rows.valid(a.tilt.value) {
                push("ROW_SHADING_INVALID", Severity::Error, format!("{base}/row_shading"),
                    "Row shading requires positive row dimensions, a pitch at least as large as the projected row width and at least one cell row per module.".into());
            }
        }
        if let Some(shade) = &a.archived_shading {
            let wired = archived_counts.as_ref().and_then(|counts| counts.get(&a.id)).copied().unwrap_or_default();
            if !shade.valid() {
                push("ARCHIVED_SHADE_INVALID", Severity::Error, format!("{base}/archived_shading"), "The saved shade data requires 8,760 hourly fractions and a valid orientation.".into());
            } else if !shade.applies_to(a, &p.site, wired) {
                push("ARCHIVED_SHADE_INPUTS", Severity::Warning, format!("{base}/archived_shading"), "Saved 3D shading is skipped when the site, array orientation, module or wired module count differs from the archive.".into());
            }
        }
        let Some(m) = p.library.module(&a.module_id.value) else { push("MODULE_MISSING", Severity::Error, format!("{base}/module_id"), format!("Module '{}' is not in the project library.", a.module_id.value)); continue };
        if let Some(Err(msg)) = m.iam.as_ref().map(crate::IamModel::validate) { push("IAM_MODEL_INVALID", Severity::Error, format!("{base}/module_id"), format!("Module '{}': {msg}", m.model)); }
        if let Some(mp) = &m.model_params {
            if !mp.fit_acceptable { push("MODULE_FIT_APPROX", Severity::Warning, format!("{base}/module_id"), format!("Module datasheet could only be fitted approximately (Pmp error {:.2} %, γ error {:.3} %/K). Check the datasheet values.", mp.pmp_rel_err * 100.0, mp.gamma_abs_err)); }
        } else { push("MODULE_NOT_FITTED", Severity::Error, format!("{base}/module_id"), "Module has no fitted electrical model.".into()); }
        if let Some(roof) = &a.roof {
            let roof_kwp = roof.modules.len() as f64 * m.pmp_stc() / 1000.0;
            if a.target_kwp.is_user() && a.target_kwp.value > roof_kwp + 1e-6 {
                push("ROOF_LIMITS_SIZE", Severity::Warning, format!("{base}/target_kwp"), format!("The roof fits {} modules ({roof_kwp:.2} kWp); the requested {:.2} kWp cannot be reached.", roof.modules.len(), a.target_kwp.value));
            }
        }
    }
    electrical_issues(p, &mut push);
    phase_issues(p, &mut push);
    plant_issues(p, &mut push);
    scene_issues(p, &mut push);
    v
}

/// Scene geometry and the binding of module fields to electrical arrays.
fn scene_issues(p: &Project, push: &mut impl FnMut(&'static str, Severity, String, String)) {
    let Some(sc) = &p.scene else { return };
    for i in solarcraft_scene::validate(sc) {
        let sev = match i.severity.as_str() { "error" => Severity::Error, "warning" => Severity::Warning, _ => Severity::Info };
        push(solarcraft_scene::static_code(&i.code), sev, format!("/scene/{}", i.subject), i.message);
    }
    let electrical = crate::derive::electrical(p);
    let assigned = crate::derive::modules_by_array(&electrical);
    for a in &p.arrays {
        let routes = sc.fields.iter().filter(|f| f.array_id.as_deref() == Some(&a.id)).flat_map(|f| &f.strings);
        if let Err(reason) = crate::plant::check_mppt_bindings(&electrical, &a.id, routes) {
            push("SCENE_MPPT_BINDING", Severity::Error, "/scene/fields".into(), format!("{}: {reason}.", a.name.value));
        }
    }
    let mut placed = std::collections::HashMap::new();
    for f in &sc.fields {
        if let Some(aid) = &f.array_id { *placed.entry(aid.as_str()).or_insert(0) += f.modules.len(); }
    }
    for (k, f) in sc.fields.iter().enumerate() {
        let Some(aid) = &f.array_id else { continue };
        let ptr = format!("/scene/fields/{k}");
        let Some(a) = p.arrays.iter().find(|a| &a.id == aid) else { push("SCENE_FIELD_ARRAY", Severity::Error, ptr, format!("Field {} feeds array {aid}, which does not exist.", f.id)); continue };
        if f.modules.is_empty() { continue; }
        let strung = assigned.get(aid).copied().unwrap_or(0) as usize;
        let scene_count = placed[aid.as_str()];
        if strung != scene_count {
            push("SCENE_FIELD_COUNT", Severity::Warning, ptr.clone(), format!("The scene holds {scene_count} modules for array {} with {strung} wired modules. Check the bound fields and wiring.", a.name.value));
        }
        if let Some((t, az)) = sc.field_orientation(f) {
            let daz = ((az - a.azimuth.value + 540.0) % 360.0 - 180.0).abs();
            if (t - a.tilt.value).abs() > 1.0 || daz > 1.0 {
                push("SCENE_FIELD_ORIENTATION", Severity::Warning, ptr.clone(), format!("Field {} faces tilt {t:.1}° / azimuth {az:.1}° but array {} uses {:.1}° / {:.1}°; bind the field again to copy its orientation.", f.id, a.name.value, a.tilt.value, a.azimuth.value));
            }
        }
        if let Some(m) = p.library.module(&a.module_id.value) {
            let (l, w) = (m.length_m.max(m.width_m), m.length_m.min(m.width_m));
            if (l - f.module.length).abs() > 0.02 || (w - f.module.width).abs() > 0.02 {
                push("SCENE_FIELD_MODULE_SIZE", Severity::Warning, ptr, format!("Field {} was laid out for {:.3} × {:.3} m modules; {} is {l:.3} × {w:.3} m. Place the modules again.", f.id, f.module.length, f.module.width, m.model));
            }
        }
    }
}

type Push<'a> = dyn FnMut(&'static str, Severity, String, String) + 'a;

/// Checks on the resolved inverter/MPPT stringing (manual or derived).
fn electrical_issues(p: &Project, push: &mut Push) {
    let e = crate::derive::electrical(p);
    let test_temperature = p.simulation.cold_voltage_temperature_c.unwrap_or(T_CELL_MIN);
    let manual = p.electrical.manual && !p.electrical.inverters.is_empty();
    let base_of = |u: usize| if manual { format!("/electrical/inverters/{u}") } else { "/arrays".to_string() };
    if e.inverters.is_empty() && !p.arrays.is_empty() { push("INVERTER_MISSING", Severity::Error, "/arrays/0/inverter_id".into(), "No inverter selected.".into()); }
    for (ui, u) in e.inverters.iter().enumerate() {
        let base = base_of(ui);
        let Some(inv) = p.library.inverter(&u.inverter_id) else { push("INVERTER_MISSING", Severity::Error, format!("{base}/inverter_id"), format!("{}: inverter '{}' is not in the project library.", u.name, u.inverter_id)); continue };
        if inv.modules_per_unit.is_some() && inv.module_level().is_none() {
            push("MICROINVERTER_UNITS", Severity::Error, format!("{base}/inverter_id"), format!("{}: a module-level inverter serves 1, 2 or 4 modules per unit.", u.name));
        }
        if inv.module_level().is_some() { micro_issues(p, u, inv, &base, push); continue; }
        if u.mppts.len() > inv.mppt_count as usize && u.mppts[inv.mppt_count as usize..].iter().any(|g| !g.is_empty()) {
            push("MPPT_INDEX", Severity::Error, format!("{base}/mppts"), format!("{}: strings assigned to MPPT {} but {} {} has only {} MPPT input(s).", u.name, u.mppts.len(), inv.manufacturer, inv.model, inv.mppt_count));
        }
        let mut stc_w = 0.0;
        for (mi, groups) in u.mppts.iter().enumerate() {
            if groups.is_empty() { continue; }
            let mp = format!("{base}/mppts/{mi}");
            let lbl = format!("{} MPPT {}", u.name, mi + 1);
            let inp = inv.input(mi);
            let mut limits = vec![None; groups.len()];
            let mut lens = vec![];
            let mut mods = vec![];
            for (gi, g) in groups.iter().enumerate() {
                let Some(a) = p.arrays.iter().find(|a| a.id == g.array_id) else { push("STRING_ARRAY_MISSING", Severity::Error, mp.clone(), format!("{lbl}: array '{}' does not exist.", g.array_id)); continue };
                let Some(m) = p.library.module(&a.module_id.value) else { continue };
                if g.modules_per_string == 0 || g.strings == 0 { push("STRING_EMPTY", Severity::Error, mp.clone(), format!("{lbl}: a string group has zero modules or strings.")); continue; }
                let n = g.modules_per_string as f64;
                let voc_cold = cold_open_circuit_voltage(m, p.simulation.cold_voltage_temperature_c);
                let (_, vmp_hot) = module_voltages(m, T_CELL_MAX);
                let (_, vmp_cold) = module_voltages(m, T_CELL_MIN);
                if m.requires_transformer_inverter && inv.transformer == Some(false) { push("MODULE_NEEDS_TRANSFORMER", Severity::Error, mp.clone(), format!("{lbl}: {} {} may only be used with a transformer inverter; {} {} is transformerless.", m.manufacturer, m.model, inv.manufacturer, inv.model)); }
                if let Some(o) = &g.optimizer {
                    if !o.valid() { push("OPTIMIZER_RATING", Severity::Error, mp.clone(), format!("{lbl}: invalid {} buck optimizer ratings.", o.model)); continue; }
                    if voc_cold > o.input_max_v {
                        push("OPTIMIZER_INPUT_VOLTAGE", Severity::Error, mp.clone(), format!("{lbl}: cold module Voc {voc_cold:.1} V exceeds the {} input limit {:.1} V.", o.model, o.input_max_v));
                    }
                    if m.i_sc > o.input_max_a {
                        push("OPTIMIZER_INPUT_CURRENT", Severity::Warning, mp.clone(), format!("{lbl}: module Isc {:.1} A exceeds the {} operating input-current limit {:.1} A. The replay applies the operating limit; check the separate short-circuit rating.", m.i_sc, o.model, o.input_max_a));
                    }
                }
                let cap = |v: f64| g.optimizer.as_ref().map_or(v, |o| v.min(o.output_max_v));
                limits[gi] = Some((n * cap(voc_cold), n * cap(vmp_hot), n * cap(vmp_cold), m.max_system_voltage_v));
                mods.push(m.id.clone());
                stc_w += n * g.strings as f64 * m.pmp_stc();
            }
            for chain in crate::plant::physical_strings(groups) {
                let first = &groups[chain[0]];
                if chain.iter().any(|&i| groups[i].strings != first.strings) {
                    push("STRING_SERIES_COUNT", Severity::Error, mp.clone(), format!("{lbl}: series segments must have equal parallel multiplicity."));
                    continue;
                }
                let Some(series) = chain.iter().map(|&i| limits[i]).collect::<Option<Vec<_>>>() else { continue; };
                let (voc, hot, cold) = series.iter().fold((0.0, 0.0, 0.0), |(v, h, c), n| (v + n.0, h + n.1, c + n.2));
                let count: u32 = chain.iter().map(|&i| groups[i].modules_per_string).sum();
                lens.push(count);
                if let Some(vmax) = series.iter().filter_map(|item| item.3).reduce(f64::min).filter(|&vmax| voc > vmax) {
                    push("MODULE_SYSTEM_VOLTAGE", Severity::Error, mp.clone(), format!("{lbl}: string Voc {voc:.0} V at {test_temperature} °C exceeds the module's maximum system voltage {vmax:.0} V."));
                }
                if voc > inv.v_dc_max {
                    push("STRING_VOC_MAX", Severity::Error, mp.clone(), format!("{lbl}: {count} modules in series reach Voc {voc:.0} V at {test_temperature} °C, above the inverter maximum {:.0} V.", inv.v_dc_max));
                }
                let regular = chain.iter().all(|&i| groups[i].optimizer.is_none());
                if regular && hot < inp.v_min { push("STRING_VMP_MIN", Severity::Warning, mp.clone(), format!("{lbl}: string Vmp at {T_CELL_MAX} °C is {hot:.0} V, below the MPPT minimum {:.0} V: the simulation shows the loss on hot days.", inp.v_min)); }
                if regular && cold > inp.v_max { push("STRING_VMP_MAX", Severity::Warning, mp.clone(), format!("{lbl}: string Vmp at {T_CELL_MIN} °C is {cold:.0} V, above the MPPT maximum {:.0} V.", inp.v_max)); }
            }
            let (isc, imp, _, direct_isc) = string_currents(p, groups);
            let (isc_lim, isc_txt) = match inp.i_sc_max { Some(x) => (x, format!("the input's {x:.1} A short-circuit rating")), None => (inp.i_max * 1.25, format!("125 % of the {:.1} A input limit", inp.i_max)) };
            if isc > isc_lim {
                if direct_isc <= isc_lim { push("OPTIMIZER_OUTPUT_CURRENT", Severity::Warning, mp.clone(), format!("{lbl}: optimizer output envelope {isc:.1} A exceeds {isc_txt}. Confirm device-specific short-circuit behavior separately.")); }
                else { push("MPPT_CURRENT", Severity::Error, mp.clone(), format!("{lbl}: short-circuit current {direct_isc:.1} A exceeds {isc_txt}. Move strings to another MPPT.")); }
            }
            else if imp > inp.i_max { push("MPPT_CURRENT_LIMITED", Severity::Warning, mp.clone(), format!("{lbl}: MPP current {imp:.1} A exceeds the {:.1} A input limit; the inverter will limit current (simulated).", inp.i_max)); }
            let stc_mppt: f64 = groups.iter().filter_map(|g| { let a = p.arrays.iter().find(|a| a.id == g.array_id)?; let m = p.library.module(&a.module_id.value)?; Some(g.strings as f64 * g.modules_per_string as f64 * m.pmp_stc()) }).sum();
            if let Some(pm) = inp.p_max_w { if stc_mppt > pm * 1.3 { push("MPPT_POWER", Severity::Warning, mp.clone(), format!("{lbl}: {:.0} W STC on an input rated {pm:.0} W; the input limits power (simulated).", stc_mppt)); } }
            lens.sort(); lens.dedup();
            if lens.len() > 1 { push("MPPT_STRING_LENGTHS", Severity::Warning, mp.clone(), format!("{lbl}: parallel strings of different lengths ({lens:?} modules) share one MPP tracker; the mismatch loss is simulated.")); }
            mods.sort(); mods.dedup();
            if mods.len() > 1 { push("MPPT_MIXED_MODULES", Severity::Warning, mp.clone(), format!("{lbl}: different module types on one MPP tracker.")); }
        }
        // Aggregate DC limits, connectors and MPPT interconnection rules.
        let (isc_all, imp_all, n_strings, direct_isc_all) = u.mppts.iter().map(|groups| string_currents(p, groups))
            .fold((0.0, 0.0, 0, 0.0), |(s, i, n, d), (b, c, k, a)| (s+b, i+c, n+k, d+a));
        if let Some(x) = inv.i_sc_dc_max { if isc_all > x {
            let severity = if direct_isc_all > x { Severity::Error } else { Severity::Warning };
            push("INVERTER_ISC_TOTAL", severity, format!("{base}/mppts"), format!("{}: total current envelope {isc_all:.1} A exceeds the inverter's {x:.1} A short-circuit limit.", u.name));
        } }
        if let Some(x) = inv.i_dc_max { if imp_all > x { push("INVERTER_IDC_TOTAL", Severity::Warning, format!("{base}/mppts"), format!("{}: total MPP current {imp_all:.1} A exceeds the inverter's {x:.1} A operating limit.", u.name)); } }
        if let Some(c) = inv.dc_connectors { if c > 0 && n_strings > c { push("INVERTER_CONNECTORS", Severity::Warning, format!("{base}/mppts"), format!("{}: {n_strings} strings but {c} DC input connectors; strings must be combined before the inverter.", u.name)); } }
        if let (Some(ph), 1) = (inv.phases, p.grid.phases) { if ph == 3 { push("INVERTER_PHASES", Severity::Error, format!("{base}/inverter_id"), format!("{}: a three-phase inverter cannot connect to a single-phase grid.", u.name)); } }
        let used: Vec<usize> = u.mppts.iter().enumerate().filter(|(_, g)| !g.is_empty()).map(|(i, _)| i).collect();
        let linked: usize = u.interconnected.iter().filter(|g| g.len() > 1).map(|g| g.len()).sum();
        match inv.mppt_interconnection {
            Some(0) if linked > 0 => push("MPPT_INTERCONNECT", Severity::Error, format!("{base}/interconnected"), format!("{}: this inverter does not allow interconnecting MPP trackers.", u.name)),
            Some(2) if linked > 0 && !(u.interconnected.len() == 1 && used.iter().all(|i| u.interconnected[0].contains(i)) && u.interconnected[0].len() == inv.mppt_count as usize) =>
                push("MPPT_INTERCONNECT", Severity::Error, format!("{base}/interconnected"), format!("{}: this inverter requires either no interconnection or all {} trackers interconnected.", u.name, inv.mppt_count)),
            _ => {}
        }
        if u.interconnected.iter().flatten().any(|&i| i >= inv.mppt_count as usize) { push("MPPT_INTERCONNECT", Severity::Error, format!("{base}/interconnected"), format!("{}: interconnection names an MPPT the inverter does not have.", u.name)); }
        if stc_w > 0.0 {
            let r = stc_w / inv.pac_max_w;
            if !(0.8..=1.5).contains(&r) { push("DC_AC_RATIO", Severity::Warning, format!("{base}/inverter_id"), format!("{}: DC/AC ratio {r:.2} is outside 0.8–1.5.", u.name)); }
        }
    }
    let used = crate::derive::modules_by_array(&e);
    for (i, a) in p.arrays.iter().enumerate() {
        let n = used.get(&a.id).copied().unwrap_or(0);
        if n == 0 { push("ARRAY_UNASSIGNED", Severity::Warning, format!("/arrays/{i}"), format!("{} has no modules assigned to an inverter.", a.name.value)); }
        if let Some(roof) = &a.roof {
            if n as usize > roof.modules.len() {
                push("ROOF_CAPACITY", Severity::Error, format!("/arrays/{i}/strings"), format!("{}: {n} modules in strings, but only {} fit on the roof layout.", a.name.value, roof.modules.len()));
            }
        }
    }
}

/// Module-level units: every module has its own tracker, so string length, string mismatch and
/// string voltage windows do not apply; the per-input limits and DC/AC ratio do.
fn micro_issues(p: &Project, u: &crate::plant::InverterUnit, inv: &crate::equipment::InverterSpec, base: &str, push: &mut Push) {
    let per_unit = inv.module_level().unwrap_or(1);
    let inp = inv.input(0);
    let mp = format!("{base}/mppts");
    let (mut stc_w, mut modules) = (0.0, 0u32);
    for g in u.mppts.iter().flatten() {
        let Some(a) = p.arrays.iter().find(|a| a.id == g.array_id) else { push("STRING_ARRAY_MISSING", Severity::Error, mp.clone(), format!("{}: array '{}' does not exist.", u.name, g.array_id)); continue };
        let Some(m) = p.library.module(&a.module_id.value) else { continue };
        if g.modules_per_string == 0 || g.strings == 0 { push("STRING_EMPTY", Severity::Error, mp.clone(), format!("{}: a string group has zero modules or strings.", u.name)); continue; }
        if g.optimizer.is_some() || g.series_chain.is_some() {
            push("MICRO_STRING_FEATURES", Severity::Error, mp.clone(), format!("{}: power optimizers and series-linked areas cannot be combined with module-level conversion.", u.name));
        }
        if m.requires_transformer_inverter && inv.transformer == Some(false) { push("MODULE_NEEDS_TRANSFORMER", Severity::Error, mp.clone(), format!("{}: {} {} may only be used with a transformer inverter; {} {} is transformerless.", u.name, m.manufacturer, m.model, inv.manufacturer, inv.model)); }
        let voc = cold_open_circuit_voltage(m, p.simulation.cold_voltage_temperature_c);
        let (_, vmp_hot) = module_voltages(m, T_CELL_MAX);
        let (_, vmp_cold) = module_voltages(m, T_CELL_MIN);
        if m.max_system_voltage_v.is_some_and(|vmax| voc > vmax) { push("MODULE_SYSTEM_VOLTAGE", Severity::Error, mp.clone(), format!("{}: module Voc {voc:.0} V exceeds the module's maximum system voltage.", u.name)); }
        if voc > inv.v_dc_max { push("STRING_VOC_MAX", Severity::Error, mp.clone(), format!("{}: module Voc {voc:.0} V is above the microinverter maximum {:.0} V.", u.name, inv.v_dc_max)); }
        if vmp_hot < inp.v_min { push("STRING_VMP_MIN", Severity::Warning, mp.clone(), format!("{}: module Vmp at {T_CELL_MAX} °C is {vmp_hot:.0} V, below the MPPT minimum {:.0} V.", u.name, inp.v_min)); }
        if vmp_cold > inp.v_max { push("STRING_VMP_MAX", Severity::Warning, mp.clone(), format!("{}: module Vmp at {T_CELL_MIN} °C is {vmp_cold:.0} V, above the MPPT maximum {:.0} V.", u.name, inp.v_max)); }
        let (isc_lim, isc_txt) = match inp.i_sc_max { Some(x) => (x, format!("the input's {x:.1} A short-circuit rating")), None => (inp.i_max * 1.25, format!("125 % of the {:.1} A input limit", inp.i_max)) };
        if m.i_sc > isc_lim { push("MPPT_CURRENT", Severity::Error, mp.clone(), format!("{}: module short-circuit current {:.1} A exceeds {isc_txt}.", u.name, m.i_sc)); }
        else if m.i_mp > inp.i_max { push("MPPT_CURRENT_LIMITED", Severity::Warning, mp.clone(), format!("{}: module MPP current {:.1} A exceeds the {:.1} A input limit; the inverter will limit current (simulated).", u.name, m.i_mp, inp.i_max)); }
        if g.modules_per_string % per_unit != 0 { push("MICRO_UNIT_GROUPING", Severity::Warning, mp.clone(), format!("{}: {} modules per string do not fill whole units of {per_unit}; the last unit of each string is partly used.", u.name, g.modules_per_string)); }
        stc_w += f64::from(g.strings * g.modules_per_string) * m.pmp_stc();
        modules += g.strings * g.modules_per_string;
    }
    if let (Some(3), 1) = (inv.phases, p.grid.phases) { push("INVERTER_PHASES", Severity::Error, format!("{base}/inverter_id"), format!("{}: a three-phase inverter cannot connect to a single-phase grid.", u.name)); }
    if modules > 0 {
        let r = stc_w / f64::from(modules) * f64::from(per_unit) / inv.pac_max_w;
        if !(0.8..=1.5).contains(&r) { push("DC_AC_RATIO", Severity::Warning, format!("{base}/inverter_id"), format!("{}: DC/AC ratio {r:.2} per unit is outside 0.8–1.5.", u.name)); }
    }
}

/// Phase assignments and the unbalance limit (ELEC-014).
fn phase_issues(p: &Project, push: &mut Push) {
    let limit = p.ac_phases.unbalance_limit_va;
    if limit.is_some_and(|v| !v.is_finite() || v < 0.0) {
        push("AC_PHASE_LIMIT", Severity::Error, "/ac_phases/unbalance_limit_va".into(), "The phase unbalance limit must be a non-negative apparent power in VA.".into());
        return;
    }
    let electrical = crate::derive::electrical(p);
    for (key, connection) in &p.ac_phases.assignments {
        let three = p.library.inverter(&electrical.inverters.iter().find(|u| &u.id == key).map(|u| u.inverter_id.clone()).unwrap_or_default())
            .map(|inv| inv.phases == Some(3));
        let pointer = format!("/ac_phases/assignments/{key}");
        match (three, connection) {
            (Some(true), c) if c.single_phase().is_some() => push("AC_PHASE_INVERTER", Severity::Error, pointer, format!("{key}: a three-phase inverter cannot be assigned to a single phase.")),
            (Some(false), crate::phases::PhaseConnection::ThreePhase) => push("AC_PHASE_INVERTER", Severity::Error, pointer, format!("{key}: a single-phase inverter cannot be assigned to the three-phase connection.")),
            _ => {}
        }
    }
    let r = crate::phases::analyse(p);
    if r.exceeded {
        push("AC_PHASE_UNBALANCE", Severity::Warning, "/ac_phases".into(), format!("Phase unbalance {:.0} VA (L1 {:.0}, L2 {:.0}, L3 {:.0} VA) exceeds the limit of {:.0} VA.", r.unbalance_va, r.per_phase_va[0], r.per_phase_va[1], r.per_phase_va[2], r.limit_va));
    }
}

fn string_currents(p: &Project, groups: &[crate::plant::StringGroup]) -> (f64, f64, u32, f64) {
    crate::plant::physical_strings(groups).into_iter().fold((0.0, 0.0, 0, 0.0), |(isc, imp, n, direct_isc), chain| {
        let count = groups[chain[0]].strings;
        let with_converter = chain.iter().any(|&i| groups[i].optimizer.is_some());
        let current = |working| chain.iter().filter_map(|&i| {
            let g = &groups[i];
            let m = p.arrays.iter().find(|a| a.id == g.array_id).and_then(|a| p.library.module(&a.module_id.value))?;
            Some(g.optimizer.as_ref().map_or(if working {m.i_mp} else {m.i_sc}, |o| o.output_max_a))
        }).reduce(f64::min).unwrap_or(0.0) * f64::from(count);
        let chain_isc = current(false);
        let verified_isc = if with_converter { 0.0 } else { chain_isc };
        (isc + chain_isc, imp + current(true), n.saturating_add(count), direct_isc + verified_isc)
    })
}

fn validate_clusters(p: &Project, push: &mut Push) {
    use crate::{plant::Coupling, workflow::SystemType};
    let clusters = &p.island_clusters;
    if clusters.is_empty() || !p.workflow.system.islanded() { return; }
    let list = "/island_clusters";
    if !(1..=50).contains(&p.economics.horizon_years) || !(-99.0..=100.0).contains(&p.economics.discount_rate_pct) {
        push("ISLAND_FINANCE", Severity::Error, "/economics".into(), "Check the shared cost horizon and discount rate.".into());
    }
    let electrical = crate::derive::electrical(p);
    let mut units = std::collections::HashSet::new();
    let mut names = std::collections::HashSet::new();
    let mut share = 0.0;
    let mut shares_site_load = false;
    if clusters.len() > 24 {
        push("ISLAND_CLUSTER_COUNT", Severity::Error, list.into(), "Use at most 24 independently dispatched islands.".into());
        return;
    }
    for (i, c) in clusters.iter().enumerate() {
        let path = format!("{list}/{i}");
        if let Some(load) = &c.load {
            use crate::plant::LoadProfile;
            let valid = match &load.profile {
                LoadProfile::None => false,
                LoadProfile::Synthetic { .. } => (0.000_001..=1e12).contains(&load.annual_kwh),
                LoadProfile::Series { blob, values, step_minutes, .. } => !blob.is_empty() && *values >= 8760
                    && *step_minutes > 0 && 60 % *step_minutes == 0,
            };
            if !valid {
                push("ISLAND_CLUSTER_PROFILE", Severity::Error, format!("{path}/load"), "Configure a positive synthetic load or import a local interval series for this island.".into());
            }
        } else {
            shares_site_load = true;
            share += c.load_share_pct;
        }
        if c.name.trim().is_empty() || c.name.len() > 100 || !names.insert(c.name.as_str())
            || !(0.0..=100.0).contains(&c.load_share_pct) {
            push("ISLAND_CLUSTER", Severity::Error, path.clone(), "Give each island a unique name and a load share from 0% to 100%.".into());
        }
        for id in &c.inverter_units {
            if !electrical.inverters.iter().any(|u| &u.id == id) || !units.insert(id.as_str()) {
                push("ISLAND_CLUSTER_INVERTER", Severity::Error, path.clone(), format!("Inverter unit '{id}' must exist and belong to only one island."));
            }
        }
        if matches!(&c.storage.coupling, Coupling::DcHybrid { unit_id } if !c.inverter_units.contains(unit_id)) {
            push("ISLAND_CLUSTER_HYBRID", Severity::Error, path.clone(), "A DC-coupled battery must use an inverter on the same island.".into());
        }
        let mut child = p.clone();
        child.island_clusters.clear();
        child.additional_storage.clear();
        child.hourly_cables = Default::default();
        child.storage = Some(c.storage.clone());
        child.island_plan = c.controls.clone();
        child.workflow.system = if c.storage.generator_id.is_some() { SystemType::OffGridGenerator } else { SystemType::OffGrid };
        plant_issues(&child, &mut |code, severity, pointer, message| {
            if pointer.starts_with("/storage") || pointer == "/island_plan" {
                let suffix = if pointer == "/island_plan" { "/controls" } else { &pointer };
                push(code, severity, format!("{path}{suffix}"), message);
            }
        });
    }
    if units.len() != electrical.inverters.len() || (shares_site_load && (share - 100.0).abs() > 1e-6) {
        push("ISLAND_CLUSTER_ALLOCATION", Severity::Error, list.into(), "Assign every PV inverter unit once. Islands sharing the site load must split 100% of that profile.".into());
    }
    if p.workflow.system == SystemType::OffGridGenerator && clusters.iter().all(|c| c.storage.generator_id.is_none()) {
        push("ISLAND_GENERATOR_REQUIRED", Severity::Error, list.into(), "At least one island needs a generator in this workflow.".into());
    }
}
/// Grid, loads, storage and tariff checks.
fn plant_issues(p: &Project, push: &mut Push) {
    use crate::{plant::{Coupling, LoadProfile}, workflow::SystemType};
    let system = p.workflow.system;
    let all_islands_have_loads = system.islanded() && !p.island_clusters.is_empty() && p.island_clusters.iter().all(|c| c.load.is_some());
    let has_consumer_load = p.consumer_loads.iter().any(|c| !matches!(c.profile, LoadProfile::None));
    if !matches!(system, SystemType::Custom | SystemType::GridExport) && !all_islands_have_loads
        && !has_consumer_load && matches!(p.loads.profile, LoadProfile::None) {
        push("WORKFLOW_LOAD_REQUIRED", Severity::Error, "/loads/profile".into(), "Select a consumption profile on the Consumption page.".into());
    }
    if (system.needs_ev() && p.ev.is_none() && p.fleet.is_none()) || p.ev.as_ref().is_some_and(|ev| !ev.valid()) {
        push("EV_CONFIGURATION", Severity::Error, "/ev".into(), "Configure EV energy, charger power, charging efficiency and arrival/departure hours.".into());
    }
    if (system.needs_heating() && p.heating.is_none()) || p.heating.as_ref().is_some_and(|heat| !heat.valid()) {
        push("HEATING_CONFIGURATION", Severity::Error, "/heating".into(), "Configure a valid heating demand, heat pump and backup capacity.".into());
    }
    if !p.imported_ev_groups.is_empty() && p.fleet.is_none() {
        push("IMPORTED_EV_NOT_SIMULATED", Severity::Warning, "/imported_ev_groups".into(), "This project has archived EV data but no active fleet. Reimport the source archive or configure a fleet on the Electric Vehicles page.".into());
    }
    if p.fleet.as_ref().is_some_and(|fleet| !fleet.valid()) {
        push("EV_FLEET", Severity::Error, "/fleet".into(), "Check vehicle groups, weekday schedules, state of charge and shared charger limits.".into());
    }
    if p.heat_store.as_ref().is_some_and(|store| !store.valid() || p.heating.is_none()) {
        push("HEAT_STORE", Severity::Error, "/heat_store".into(), "Thermal storage requires valid capacity, heat limits and a configured heat pump.".into());
    }
    extras_issues(p, push);
    if let Some(plan) = p.island_plan.as_ref().filter(|_| system.islanded() && p.island_clusters.is_empty()) {
        if !plan.valid() || p.economics.horizon_years == 0 || p.economics.horizon_years > 50
            || !(-99.0..=100.0).contains(&p.economics.discount_rate_pct) {
            push("ISLAND_PLAN", Severity::Error, "/island_plan".into(), "Check generator settings, cost horizon and discount rate.".into());
        }
        if system == SystemType::OffGridGenerator && plan.charge_battery
            && p.storage.as_ref().is_some_and(|st| matches!(st.coupling, Coupling::DcHybrid { .. })
                || plan.start_soc_pct < st.soc_min_pct || plan.stop_soc_pct > st.soc_max_pct)
        {
            push("ISLAND_GENERATOR_CHARGE", Severity::Error, "/island_plan".into(), "Generator charging requires an AC battery converter and thresholds inside its SOC window.".into());
        }
    }
    if !p.hourly_cables.routed.is_empty() {
        if let Err(error) = crate::cable::routed(p, &crate::derive::electrical(p)) {
            push("ROUTED_CABLE_LOSS", Severity::Error, "/hourly_cables/routed".into(), error);
        }
    }
    for value in [p.hourly_cables.dc_pct, p.hourly_cables.ac_pct].into_iter().flatten() {
        if !(0.0..=25.0).contains(&value) { push("HOURLY_CABLE_LOSS", Severity::Error, "/hourly_cables".into(), "The hourly cable model requires a design-point loss between 0% and 25%.".into()); }
    }
    for (key, loss) in [("dc_wiring_pct", p.losses.dc_wiring_pct.value), ("ac_wiring_pct", p.losses.ac_wiring_pct.value)] {
        if !(0.0..100.0).contains(&loss) {
            push("CABLE_LOSS_RANGE", Severity::Error, format!("/losses/{key}"), "Wiring loss must be at least zero and below 100%.".into());
        }
    }
    validate_clusters(p, push);
    if system.needs_storage() && p.storage.is_none() && p.island_clusters.is_empty() {
        push("WORKFLOW_STORAGE_REQUIRED", Severity::Error, "/storage".into(), "Configure the battery on the Battery page.".into());
    }
    if system == SystemType::OffGridGenerator && p.storage.as_ref().is_some_and(|s| s.generator_id.is_none()) {
        push("ISLAND_GENERATOR_REQUIRED", Severity::Error, "/storage/generator_id".into(), "Select a backup generator on the Battery page.".into());
    }
    if let Some(l) = p.grid.export_limit_kw { if l < 0.0 { push("GRID_EXPORT_LIMIT", Severity::Error, "/grid/export_limit_kw".into(), "Export limit cannot be negative.".into()); } }
    if !matches!(p.grid.phases, 1 | 3) { push("GRID_PHASES", Severity::Error, "/grid/phases".into(), "Grid connection must be single-phase (1) or three-phase (3).".into()); }
    if !all_islands_have_loads && matches!(p.loads.profile, LoadProfile::Synthetic { .. }) && p.loads.annual_kwh <= 0.0 { push("LOAD_ANNUAL", Severity::Error, "/loads/annual_kwh".into(), "Annual consumption must be positive.".into()); }
    if !all_islands_have_loads && !(0.0..=1.0).contains(&p.loads.critical_fraction) { push("LOAD_CRITICAL", Severity::Error, "/loads/critical_fraction".into(), "Critical load share must be between 0 and 1.".into()); }
    if !p.additional_storage.is_empty() && (p.storage.is_none() || p.additional_storage.len() > 31 || system.islanded()
        || p.storage_banks().any(|s| s.generator_id.is_some())) {
        push("STORAGE_TOPOLOGY", Severity::Error, "/additional_storage".into(),
            "A shared bus supports up to 32 battery groups with a primary battery and a grid connection. A generator requires a separate setup.".into());
    }
    let paths = p.storage.iter().map(|s| ("/storage".to_owned(), s))
        .chain(p.additional_storage.iter().enumerate().map(|(i, s)| (format!("/additional_storage/{i}"), s)));
    let mut hybrid_ports = std::collections::HashSet::new();
    for (base, st) in paths {
        let Some(b) = p.library.battery(&st.battery_id) else { push("BATTERY_MISSING", Severity::Error, format!("{base}/battery_id"), format!("Battery '{}' is not in the project library.", st.battery_id)); continue };
        for (name, timed) in [("timed_charge", &st.timed_charge), ("timed_discharge", &st.timed_discharge)] {
            if let Some(t) = timed {
                if !t.target_soc_pct.is_finite() || !(st.soc_min_pct..=st.soc_max_pct).contains(&t.target_soc_pct)
                    || !t.power_kw.is_finite() || t.power_kw <= 0.0 || t.power_kw > 1e8
                    || t.periods.is_empty() || t.periods.len() > 3
                    || t.periods.iter().any(|p| p[0] >= 86400 || p[1] > 86400) {
                    push("STORAGE_TIMED_OPERATION", Severity::Error, format!("{base}/{name}"), "Timed battery operation needs a target in the SOC window, positive power and one to three daily periods.".into());
                }
            }
        }
        validate_strategy(st, &base, !p.additional_storage.is_empty(), system.islanded(), push);
        if st.strategy.effects.as_ref().is_some_and(|e| !e.valid()) {
            push("BATTERY_EFFECTS", Severity::Error, format!("{base}/strategy/effects"), "Check the battery temperature, calendar-ageing and RC parameters against their documented ranges.".into());
        }
        if st.strategy.effects.as_ref().is_some_and(|e| e.rc.is_some()) && !matches!(b.cell_model, Some(crate::cellmodel::CellModel::Ecm(_))) {
            push("BATTERY_EFFECTS_RC", Severity::Warning, format!("{base}/strategy/effects/rc"), "The RC element only acts together with the equivalent-circuit (ecm) cell model.".into());
        }
        if st.units == 0 { push("BATTERY_UNITS", Severity::Error, format!("{base}/units"), "At least one battery unit is required.".into()); }
        if st.soc_min_pct < b.soc_min_pct - 1e-9 || st.soc_max_pct > b.soc_max_pct + 1e-9 || st.soc_min_pct >= st.soc_max_pct {
            push("STORAGE_SOC_WINDOW", Severity::Error, format!("{base}/soc_min_pct"), format!("Operating SOC window {:.0}–{:.0} % must lie inside the battery's {:.0}–{:.0} % and be non-empty.", st.soc_min_pct, st.soc_max_pct, b.soc_min_pct, b.soc_max_pct));
        }
        if st.backup_reserve_pct < 0.0 || st.grid_services_pct < 0.0 || st.backup_reserve_pct + st.grid_services_pct > 100.0 + 1e-9 {
            push("STORAGE_ALLOCATION", Severity::Error, format!("{base}/backup_reserve_pct"), format!("Backup reserve {:.0} % plus grid services {:.0} % exceed the usable energy (100 %). Stored energy cannot be allocated twice.", st.backup_reserve_pct, st.grid_services_pct));
        }
        let mut pr = st.charge_priority.clone(); pr.sort_by_key(|u| *u as u8); pr.dedup();
        if pr.len() != 3 || st.charge_priority.len() != 3 { push("STORAGE_PRIORITY", Severity::Error, format!("{base}/charge_priority"), "Charge priority must list backup, self_consumption and grid_services once each.".into()); }
        match &st.coupling {
            Coupling::DcHybrid { unit_id } => {
                if !hybrid_ports.insert(unit_id) {
                    push("STORAGE_DC_PORT", Severity::Error, format!("{base}/coupling"),
                        format!("Inverter unit '{unit_id}' already has a battery bank on its DC port."));
                }
                let e = crate::derive::electrical(p);
                match e.inverters.iter().find(|u| &u.id == unit_id) {
                    None => push("STORAGE_COUPLING", Severity::Error, format!("{base}/coupling"), format!("DC coupling names inverter unit '{unit_id}', which does not exist. Units: {}.", e.inverters.iter().map(|u| u.id.as_str()).collect::<Vec<_>>().join(", "))),
                    Some(u) => match p.library.inverter(&u.inverter_id).and_then(|i| i.battery_port.clone()) {
                        None => push("STORAGE_COUPLING", Severity::Error, format!("{base}/coupling"), format!("{} has no DC battery port. Choose a hybrid inverter or AC coupling with a battery inverter.", u.name)),
                        Some(port) => if b.nominal_voltage_v < port.v_min || b.nominal_voltage_v > port.v_max {
                            push("STORAGE_VOLTAGE", Severity::Error, format!("{base}/battery_id"), format!("Battery voltage {:.0} V is outside the inverter battery port range {:.0}–{:.0} V.", b.nominal_voltage_v, port.v_min, port.v_max));
                        },
                    },
                }
            }
            Coupling::Integrated => if b.converter.is_none() {
                push("STORAGE_COUPLING", Severity::Error, format!("{base}/coupling"), format!("{} {} has no built-in converter; choose DC or AC coupling.", b.manufacturer, b.model));
            },
            Coupling::AcCoupled { battery_inverter_id } => if p.library.battery_inverter(battery_inverter_id).is_none() {
                push("STORAGE_COUPLING", Severity::Error, format!("{base}/coupling"), format!("Battery inverter '{battery_inverter_id}' is not in the project library."));
            },
        }
        if let Some(g) = &st.generator_id { if p.library.generator(g).is_none() { push("GENERATOR_MISSING", Severity::Error, format!("{base}/generator_id"), format!("Generator '{g}' is not in the project library.")); } }
        if let Coupling::AcCoupled { battery_inverter_id } = &st.coupling {
            if let Some(bi) = p.library.battery_inverter(battery_inverter_id) {
                let v = b.cells.as_ref().map_or(b.nominal_voltage_v, |c| c.pack_voltage());
                if bi.battery_v_min.is_some_and(|lo| v < lo) || bi.battery_v_max.is_some_and(|hi| v > hi) {
                    push("STORAGE_VOLTAGE", Severity::Error, format!("{base}/battery_id"), format!("Battery voltage {v:.0} V is outside the battery inverter's {:.0}–{:.0} V range.", bi.battery_v_min.unwrap_or(0.0), bi.battery_v_max.unwrap_or(f64::INFINITY)));
                }
            }
        }
        for (i, o) in st.outages.iter().enumerate() {
            if o.start_hour >= 8760 || o.hours == 0 { push("OUTAGE_RANGE", Severity::Error, format!("{base}/outages/{i}"), "Outage must start within the year (hour 0–8759) and last at least one hour.".into()); }
        }
        if let crate::plant::GridService::ExportWindow { start_hour, end_hour, power_kw } = st.grid_service {
            if start_hour > 23 || end_hour > 24 || power_kw <= 0.0 { push("GRID_SERVICE", Severity::Error, format!("{base}/grid_service"), "Export window hours must be 0–24 and power positive.".into()); }
        }
        if st.grid_services_pct > 0.0 && matches!(st.grid_service, crate::plant::GridService::None) {
            push("GRID_SERVICE_UNUSED", Severity::Warning, format!("{base}/grid_services_pct"), "Energy is allocated to grid services but no grid service is configured; it stays unused.".into());
        }
    }
    if system.islanded() { return; }
    if p.tariff.demand_minimum.as_ref().is_some_and(|rule| !rule.valid()) {
        push("DEMAND_MINIMUM", Severity::Error, "/tariff/demand_minimum".into(),
            "Enter a valid nonnegative annual minimum energy charge.".into());
    }
    if let crate::plant::ExportCompensation::NetMetering { surplus_price } = p.tariff.export {
        if !surplus_price.is_finite() || surplus_price < 0.0
            || p.tariff.net_metering.as_ref().is_some_and(|terms| !terms.valid(p.tariff.zones.as_ref())) {
            push("NET_METERING_TERMS", Severity::Error, "/tariff/net_metering".into(),
                "Check settlement periods, zone rates, surplus price, credit limits, and minimum charges.".into());
        }
    }
    for (i, t) in p.tariff.tou.iter().enumerate() {
        if t.start_hour > 23 || t.end_hour > 24 || t.months.iter().any(|m| !(1..=12).contains(m)) { push("TARIFF_PERIOD", Severity::Error, format!("/tariff/tou/{i}"), format!("Tariff period '{}' has invalid hours or months.", t.name)); }
    }
    let mut load_ids = std::collections::HashSet::new();
    if p.consumer_loads.len() > 32 {
        push("CONSUMER_LOAD_LIMIT", Severity::Error, "/consumer_loads".into(), "Configure at most 32 consumer load profiles.".into());
    }
    for (i, load) in p.consumer_loads.iter().enumerate() {
        let valid_profile = match &load.profile {
            LoadProfile::Series { blob, step_minutes, values, .. } => {
                blob.len() == 64 && blob.bytes().all(|c| c.is_ascii_hexdigit()) && matches!(step_minutes, 1 | 5 | 15 | 30 | 60)
                    && *values == 8760 * 60 / *step_minutes as usize
            }
            _ => true,
        };
        if load.id.is_empty() || load.id.len() > 80 || !load.id.bytes().all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
            || !load_ids.insert(load.id.as_str()) || load.name.trim().is_empty() || load.name.len() > 200
            || !(0.0..=1e12).contains(&load.annual_kwh) || !valid_profile {
            push("CONSUMER_LOAD", Severity::Error, format!("/consumer_loads/{i}"),
                "Use a unique consumer ID, name, and valid annual load or complete interval series.".into());
        }
    }
    let mut seen = std::collections::HashSet::new();
    let mut assigned_export = 0.0;
    for (i, rate) in p.tariff.consumer_rates.iter().enumerate() {
        let valid = seen.insert(&rate.consumer) && !rate.name.trim().is_empty() && rate.name.len() <= 200
            && rate.demand_minimum.as_ref().is_none_or(|rule| rule.valid())
            && [rate.import_price, rate.fixed_per_month, rate.demand_charge_per_kw_month]
                .iter().all(|v| v.is_finite() && *v >= 0.0);
        if !valid {
            push("CONSUMER_TARIFF", Severity::Error, format!("/tariff/consumer_rates/{i}"),
                "Use one named rate per consumer with nonnegative prices and charges.".into());
        }
        if let Some(terms) = &rate.net_metering {
            if !(0.0..=100.0).contains(&terms.export_share_pct) || !terms.surplus_price.is_finite() || terms.surplus_price < 0.0
                || !terms.terms.valid(rate.zones.as_ref()) {
                push("CONSUMER_NET_METERING", Severity::Error, format!("/tariff/consumer_rates/{i}/net_metering"),
                    "Check the export share, surplus price and net-metering terms.".into());
            } else {
                assigned_export += terms.export_share_pct;
            }
        }
    }
    if assigned_export > 100.0 + 1e-9 {
        push("CONSUMER_EXPORT_SHARES", Severity::Error, "/tariff/consumer_rates".into(),
            "Consumer export shares must add up to at most 100%.".into());
    }
    crate::economics::validate(p, push);
    if p.economics.horizon_years == 0 || p.economics.horizon_years > 50 { push("ECON_HORIZON", Severity::Error, "/economics/horizon_years".into(), "Analysis period must be 1–50 years.".into()); }
}

/// Charge strategies (delayed charging, maintenance charging, optimised dispatch) of one storage group.
fn validate_strategy(st: &crate::plant::Storage, base: &str, banks: bool, islanded: bool, push: &mut Push) {
    use crate::plant::GridService;
    let sg = &st.strategy;
    if sg.is_default() { return; }
    // Battery effects (temperature, calendar ageing, RC) are per group and allowed with several groups.
    // So is one PV-generator charge controller per group; extra controllers and the DC bus stay single-group.
    let group_only = crate::plant::StorageStrategy { effects: None, charge_controller: None, ..sg.clone() };
    if banks && !group_only.is_default() {
        push("STORAGE_STRATEGY_BANKS", Severity::Error, format!("{base}/strategy"), "Delayed, maintenance and optimised charging apply to a single battery group; remove the additional battery groups.".into());
    }
    if let Some(d) = &sg.delayed_charge {
        if !d.threshold_kw.is_finite() || d.threshold_kw < 0.0 || d.threshold_kw > 1e5 || d.fallback_hour > 23
            || d.threshold_pct_of_export_limit.is_some_and(|x| !x.is_finite() || !(0.0..=200.0).contains(&x)) {
            push("STORAGE_DELAYED_CHARGE", Severity::Error, format!("{base}/strategy/delayed_charge"), "Delayed charging needs a non-negative threshold (kW or 0-200 % of the export limit) and a fallback hour from 0 to 23.".into());
        }
    }
    if let Some(m) = &sg.maintenance {
        let target_ok = m.kind != crate::plant::MaintenanceKind::Boost || (m.target_soc_pct.is_finite() && (st.soc_min_pct..=st.soc_max_pct).contains(&m.target_soc_pct));
        if !(1..=365).contains(&m.interval_days) || !m.power_kw.is_finite() || m.power_kw <= 0.0 || m.power_kw > 1e5
            || m.start_hour > 23 || m.hold_hours > 24 || !target_ok {
            push("STORAGE_MAINTENANCE", Severity::Error, format!("{base}/strategy/maintenance"), "Maintenance charging needs an interval of 1-365 days, positive power, a start hour of 0-23, a hold of at most 24 h and (Boost) a target inside the SOC window.".into());
        }
    }
    if let Some(o) = &sg.optimized {
        if !(24..=96).contains(&o.horizon_hours) || !(8..=129).contains(&o.soc_levels) || !o.wear_cost_per_kwh.is_finite() || o.wear_cost_per_kwh < 0.0 {
            push("STORAGE_OPTIMIZED", Severity::Error, format!("{base}/strategy/optimized"), "Optimised dispatch needs a horizon of 24-96 h, 8-129 SOC levels and a non-negative wear cost.".into());
        }
        if sg.delayed_charge.is_some() || !matches!(st.grid_service, GridService::None) || islanded {
            push("STORAGE_STRATEGY_CONFLICT", Severity::Error, format!("{base}/strategy/optimized"), "Optimised dispatch replaces delayed charging and grid services and needs a grid connection; switch those off.".into());
        }
    }
}

/// Optional system-level and cell-level models (ELEC-007/008/012, STO-001/003/008/010).
fn extras_issues(p: &Project, push: &mut Push) {
    use crate::plant::Coupling;
    let x = &p.plant_extras;
    if x.transformer.as_ref().is_some_and(|t| !t.valid()) {
        push("TRANSFORMER", Severity::Error, "/plant_extras/transformer".into(), "A transformer needs a positive rating and no-load and load losses of at most 10 % of the rating.".into());
    }
    if x.consumption.as_ref().is_some_and(|c| !c.valid()) {
        push("SYSTEM_CONSUMPTION", Severity::Error, "/plant_extras/consumption".into(), "Monitoring and tracker consumption must be finite and non-negative.".into());
    }
    if x.backup.as_ref().is_some_and(|b| !b.valid()) {
        push("BACKUP_BEHAVIOUR", Severity::Error, "/plant_extras/backup".into(), "The backup transfer time must be between 0 and 3600 s.".into());
    }
    if x.cooling.as_ref().is_some_and(|c| !c.valid()) {
        push("COOLING", Severity::Error, "/plant_extras/cooling".into(), "Check the cooling set point (15-35 C), load, capacity, EER (1-12) and the daily hours.".into());
    }
    if x.backup.is_some() || p.storage_banks().any(|s| !s.outages.is_empty()) {
        let forming = p.storage_banks().any(|bank| match &bank.coupling {
            Coupling::Integrated => true,
            Coupling::AcCoupled { battery_inverter_id } => p.library.battery_inverter(battery_inverter_id).is_some_and(|b| b.grid_forming.unwrap_or(true)),
            Coupling::DcHybrid { unit_id } => crate::derive::electrical(p).inverters.iter().find(|u| &u.id == unit_id)
                .and_then(|u| p.library.inverter(&u.inverter_id)).is_some_and(|i| i.grid_forming.unwrap_or(i.battery_port.is_some())),
        });
        if !forming && p.storage_banks().any(|s| !s.outages.is_empty()) && !p.workflow.system.islanded() {
            push("BACKUP_NO_GRID_FORMING", Severity::Warning, "/storage/coupling".into(),
                "No grid-forming device (battery inverter, hybrid inverter or integrated system) can supply the outage, so PV cannot operate in it. Set plant_extras.backup.require_grid_forming to model the lost PV energy.".into());
        }
    }
    for (i, r) in p.library.pinned_categories.iter().enumerate() {
        if !crate::pinned::valid(r) { push("PINNED_RECORD_INVALID", Severity::Error, format!("/library/pinned_categories/{i}"), "A pinned category record needs a known kind and an id equal to its record's id.".into()); }
        if p.library.pinned_categories[..i].iter().any(|o| o.kind == r.kind && o.id == r.id) { push("PINNED_RECORD_DUPLICATE", Severity::Error, format!("/library/pinned_categories/{i}"), "A kind and id can be pinned only once.".into()); }
    }
    for f in crate::pinned::check_protection(p) { push(f.code, Severity::Warning, f.pointer, f.message); }
    for (i, inv) in p.library.inverters.iter().enumerate() {
        if !inv.temperature_derating_valid() {
            push("INVERTER_TEMPERATURE_DERATING", Severity::Error, format!("/library/inverters/{i}/temperature_derating"), "Temperature derating needs points in ascending temperature (-60 to 120 °C) with AC powers from 0 to twice the rated power.".into());
        }
        if inv.voltage_efficiency.as_ref().is_some_and(|v| !v.valid()) {
            push("INVERTER_VOLTAGE_EFFICIENCY", Severity::Error, format!("/library/inverters/{i}/voltage_efficiency"), "Voltage-dependent efficiency needs one to three curves with ascending DC voltage, ascending load fractions and efficiencies from 0 to 1.".into());
        }
    }
    for (i, b) in p.library.batteries.iter().enumerate() {
        let invalid = match &b.cell_model {
            Some(crate::cellmodel::CellModel::LeadAcid(l)) => !l.valid(),
            Some(crate::cellmodel::CellModel::Ecm(e)) => !e.valid(),
            None => false,
        };
        if invalid {
            push("BATTERY_CELL_MODEL", Severity::Error, format!("/library/batteries/{i}/cell_model"), "Check the cell model parameters against their documented ranges (Peukert exponent, KiBaM c and k, efficiencies, Wohler curve, OCV table, resistance, C-rates).".into());
        }
    }
    if p.plant_extras.network.as_ref().is_some_and(|n| !n.valid()) {
        push("TRANSFORMER_NETWORK", Severity::Error, "/plant_extras/network".into(), "Check the transformer network data: impedance voltage 1-25 %, X/R 0.5-50, voltages, short-circuit power, inverter fault current 1-2.5 pu and c_max 1.0-1.2.".into());
    }
    if let Some(st) = &p.storage {
        if st.strategy.dc_bus.as_ref().is_some_and(|b| !b.valid()) || (st.strategy.dc_bus.is_some() && st.strategy.charge_controller.is_none()) {
            push("DC_BUS_CONVERTER", Severity::Error, "/storage/strategy/dc_bus".into(), "A DC bus converter needs a valid efficiency and power limit and at least one charge controller.".into());
        }
        if st.strategy.extra_charge_controllers.iter().any(|c| !c.valid() || !crate::derive::electrical(p).inverters.iter().any(|u| u.id == c.unit_id))
            || (!st.strategy.extra_charge_controllers.is_empty() && st.strategy.charge_controller.is_none()) {
            push("CHARGE_CONTROLLER", Severity::Error, "/storage/strategy/extra_charge_controllers".into(), "Each additional charge controller needs a valid efficiency and current limit, an existing inverter unit, and a first charge controller must be set.".into());
        }
    }
    // PV-generator coupling: one charge controller per battery group, each on its own inverter unit.
    let groups: Vec<(String, &crate::plant::Storage)> = p.storage.iter().map(|s| ("/storage".to_string(), s))
        .chain(p.additional_storage.iter().enumerate().map(|(i, s)| (format!("/additional_storage/{i}"), s))).collect();
    let hybrid_units: Vec<&str> = groups.iter().filter_map(|(_, s)| match &s.coupling { Coupling::DcHybrid { unit_id } => Some(unit_id.as_str()), _ => None }).collect();
    let mut taken = std::collections::HashSet::new();
    for (base, st) in &groups {
        let Some(cc) = &st.strategy.charge_controller else { continue };
        let unit_ok = crate::derive::electrical(p).inverters.iter().any(|u| u.id == cc.unit_id);
        if !cc.valid() || !unit_ok || !matches!(st.coupling, Coupling::AcCoupled { .. } | Coupling::Integrated)
            || hybrid_units.contains(&cc.unit_id.as_str()) || !taken.insert(cc.unit_id.as_str()) {
            push("CHARGE_CONTROLLER", Severity::Error, format!("{base}/strategy/charge_controller"),
                "PV-generator coupling needs an existing inverter unit that no other controller or hybrid battery uses, an efficiency of 50-100 %, a positive current limit, and a battery with AC coupling or an integrated converter for discharge.".into());
        }
    }
}
