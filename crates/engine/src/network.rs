// SPDX-License-Identifier: GPL-3.0-or-later
//! Transformer network study (ELEC-008): impedance of one or two transformers in series, voltage
//! regulation at the plant bus and the point of connection, and the short-circuit levels with the
//! grid and inverter contributions for protection studies.
//!
//! Everything is computed per unit on a 1 MVA base. A transformer of rating `S_r` and impedance
//! voltage `u_k` has `z = u_k / 100 * S_b / S_r`, split into `r` and `x` by its X/R ratio. The grid
//! is a source of initial short-circuit power `S_k''` (or stiff). Short-circuit currents follow the
//! equivalent-voltage-source method of IEC 60909: `I_k'' = c V_n / (sqrt(3) |Z|)`, with the transformer
//! impedance correction `K_T = 0.95 c_max / (1 + 0.6 x_T)` when enabled. Inverters add
//! `k * I_rated` each (grid-following converters are current limited); contributions are added
//! arithmetically, which is conservative. The peak current uses `kappa = 1.02 + 0.98 exp(-3 R/X)`
//! for the grid part. Voltage regulation uses the linear `dU = r p + x q` of each stage. These are
//! screening values; a protection design needs the utility's own fault data.
use serde::{Deserialize, Serialize};
use solarcraft_model::Project;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StageResult {
    pub name: String,
    pub rated_kva: f64,
    pub uk_pct: f64,
    /// Resistive and reactive parts of the impedance voltage, %.
    pub ur_pct: f64,
    pub ux_pct: f64,
    /// Loading at the plant's peak (apparent power over rating), %.
    pub loading_pct: f64,
    /// Voltage regulation at rated load, unity power factor and 0.8 lagging, % (r, and r cos + x sin).
    pub regulation_pf1_pct: f64,
    pub regulation_pf08_pct: f64,
    /// Voltage rise of this stage at the plant's peak export, %.
    pub rise_at_peak_pct: f64,
    /// IEC 60909 correction factor applied to this transformer's impedance (1 when disabled).
    pub kt: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FaultLevel {
    pub location: String,
    pub voltage_kv: f64,
    /// Initial symmetrical short-circuit current from the grid, kA (absent for a stiff grid at the point of connection).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grid_ka: Option<f64>,
    /// Contribution of the inverters referred to this bus, kA.
    pub inverter_ka: f64,
    /// Sum of both (a stiff grid at the point of connection has no finite sum), kA.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total_ka: Option<f64>,
    /// Peak short-circuit current, kA.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub peak_ka: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NetworkStudy {
    /// Peak active power the study uses, kW (the argument or the inverters' AC rating).
    pub plant_peak_kw: f64,
    pub reactive_kvar: f64,
    pub inverter_rated_kva: f64,
    pub stages: Vec<StageResult>,
    /// Voltage of the plant (inverter) bus above the point of connection at peak export, %.
    pub plant_bus_rise_pct: f64,
    /// Voltage rise at the point of connection caused by the grid impedance, % (absent for a stiff grid).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pcc_rise_pct: Option<f64>,
    pub faults: Vec<FaultLevel>,
    pub notes: Vec<String>,
}

struct Z { r: f64, x: f64 }

fn split(z: f64, x_over_r: f64) -> Z {
    let r = z / (1.0 + x_over_r * x_over_r).sqrt();
    Z { r, x: r * x_over_r }
}

/// Run the study. `peak_ac_kw` is the plant's peak AC power; `None` uses the inverters' AC rating.
pub fn study(p: &Project, peak_ac_kw: Option<f64>) -> Result<NetworkStudy, String> {
    let net = p.plant_extras.network.as_ref().ok_or("The project has no plant_extras.network data.")?;
    let first = p.plant_extras.transformer.as_ref().ok_or("A transformer network needs plant_extras.transformer for the first transformer.")?;
    if !net.valid() { return Err("The transformer network data is out of range.".into()); }
    let inverter_kva: f64 = solarcraft_model::derive::electrical(p).inverters.iter().filter_map(|u| {
        let base = p.library.inverter(&u.inverter_id)?;
        Some(solarcraft_model::derive::module_level_unit_count(base, u).map_or(base.pac_max_w, |n| base.scaled(f64::from(n.max(1))).pac_max_w))
    }).sum::<f64>() / 1000.0;
    let peak_kw = peak_ac_kw.unwrap_or(inverter_kva).max(0.0);
    let reactive_kvar = peak_kw * net.reactive_pct_of_p / 100.0;
    let s_base_mva = 1.0;
    let apparent_kva = peak_kw.hypot(reactive_kvar);

    // Stages from the plant bus towards the grid.
    let mut raw: Vec<(String, f64, f64, f64)> = vec![("Transformer 1 (inverter side)".into(), first.rated_kva, net.uk_pct, net.x_over_r)];
    if let Some(second) = &net.second { raw.push(("Transformer 2 (grid side)".into(), second.transformer.rated_kva, second.uk_pct, second.x_over_r)); }
    let mut stages = vec![];
    let mut corrected: Vec<Z> = vec![];
    let mut bus_rise = 0.0;
    for (name, kva, uk, xr) in &raw {
        let own = split(uk / 100.0, *xr);
        let kt = if net.apply_kt { 0.95 * net.c_max / (1.0 + 0.6 * own.x) } else { 1.0 };
        let on_base = split(uk / 100.0 * s_base_mva * 1000.0 / kva, *xr);
        corrected.push(Z { r: on_base.r * kt, x: on_base.x * kt });
        let rise = (own.r * peak_kw / kva + own.x * reactive_kvar / kva) * 100.0;
        bus_rise += rise;
        let sin08 = 0.6;
        stages.push(StageResult {
            name: name.clone(), rated_kva: *kva, uk_pct: *uk, ur_pct: own.r * 100.0, ux_pct: own.x * 100.0,
            loading_pct: apparent_kva / kva * 100.0, regulation_pf1_pct: own.r * 100.0,
            regulation_pf08_pct: (own.r * 0.8 + own.x * sin08) * 100.0, rise_at_peak_pct: rise, kt,
        });
    }
    let grid = net.grid_short_circuit_mva.map(|sk| split(s_base_mva / sk, net.grid_x_over_r));
    let pcc_rise = grid.as_ref().map(|g| (g.r * peak_kw / 1000.0 + g.x * reactive_kvar / 1000.0) * 100.0);

    // Buses: LV (inverter side), optional MID, PCC.
    let mut buses: Vec<(String, f64)> = vec![("Plant bus (inverter side)".into(), net.lv_kv)];
    if net.second.is_some() { buses.push(("Intermediate bus".into(), net.mid_kv.unwrap_or(net.lv_kv.max(net.pcc_kv * 0.5)))); }
    buses.push(("Point of connection".into(), net.pcc_kv));
    let inverter_ka_lv = net.inverter_fault_current_pu * inverter_kva / (3f64.sqrt() * net.lv_kv);
    let mut faults = vec![];
    for (i, (location, kv)) in buses.iter().enumerate() {
        // Impedance from the grid down to this bus: grid plus the transformers between the grid and the bus.
        let between: Vec<&Z> = corrected.iter().skip(i).collect();
        let (mut r, mut x) = grid.as_ref().map_or((0.0, 0.0), |g| (g.r, g.x));
        for z in &between { r += z.r; x += z.x; }
        let z_total = r.hypot(x);
        let base_ka = s_base_mva / (3f64.sqrt() * kv);
        let grid_ka = (z_total > 1e-12).then(|| net.c_max * base_ka / z_total);
        let inverter_ka = inverter_ka_lv * net.lv_kv / kv;
        let total = grid_ka.map(|g| g + inverter_ka);
        let peak = grid_ka.map(|g| {
            let kappa = 1.02 + 0.98 * (-3.0 * if x > 0.0 { r / x } else { 1.0 }).exp();
            kappa * 2f64.sqrt() * g + 2f64.sqrt() * inverter_ka
        });
        faults.push(FaultLevel { location: location.clone(), voltage_kv: *kv, grid_ka, inverter_ka, total_ka: total, peak_ka: peak });
    }
    let mut notes = vec![
        "Screening values on a 1 MVA base: initial symmetrical short-circuit current by the equivalent voltage source (c_max) with grid and inverter contributions added arithmetically; voltage rise by the linear r p + x q form of each stage.".into(),
        "Inverters are modelled as current sources of the entered multiple of their rated AC current; motors and DC offset of the inverter part are not included.".into(),
    ];
    if net.grid_short_circuit_mva.is_none() { notes.push("No grid short-circuit power was given: the grid is stiff, so the fault level at the point of connection is not finite and the grid contribution at the other buses is limited by the transformers only.".into()); }
    Ok(NetworkStudy { plant_peak_kw: peak_kw, reactive_kvar, inverter_rated_kva: inverter_kva, stages, plant_bus_rise_pct: bus_rise, pcc_rise_pct: pcc_rise, faults, notes })
}

#[cfg(test)]
mod tests {
    use super::*;
    use solarcraft_model::sysext::{SeriesTransformer, Transformer, TransformerNetwork};

    fn network() -> TransformerNetwork {
        TransformerNetwork { uk_pct: 6.0, x_over_r: 5.0, lv_kv: 0.4, pcc_kv: 20.0, mid_kv: None, grid_short_circuit_mva: None, grid_x_over_r: 10.0,
            inverter_fault_current_pu: 1.1, c_max: 1.05, apply_kt: false, reactive_pct_of_p: 0.0, second: None }
    }

    fn project(net: TransformerNetwork) -> Project {
        let mut p = Project::new("p", "P", 47.0, 8.0);
        p.plant_extras.transformer = Some(Transformer { rated_kva: 630.0, no_load_loss_w: 600.0, load_loss_w: 6500.0, night_disconnect: false });
        p.plant_extras.network = Some(net);
        p
    }

    #[test]
    fn single_transformer_matches_the_hand_calculation() {
        let p = project(network());
        let s = study(&p, Some(500.0)).unwrap();
        // 630 kVA, uk 6 %: Ik'' at 400 V from a stiff grid = 630 kVA / (sqrt3 * 0.4 kV * 0.06) = 15.16 kA times c 1.05.
        let low = &s.faults[0];
        let expected = 1.05 * 0.630 / (3f64.sqrt() * 0.4 * 0.06);
        assert!((low.grid_ka.unwrap() - expected).abs() / expected < 1e-9, "{:?}", low.grid_ka);
        // r = uk / sqrt(1 + (X/R)^2): 6 % / 5.099 = 1.1767 %; rise at 500 kW unity pf = r * 500 / 630.
        assert!((s.stages[0].ur_pct - 6.0 / 26f64.sqrt()).abs() < 1e-12);
        assert!((s.plant_bus_rise_pct - s.stages[0].ur_pct * 500.0 / 630.0).abs() < 1e-12);
        // Stiff grid at the point of connection: no finite level there.
        assert!(s.faults.last().unwrap().grid_ka.is_none());
    }

    #[test]
    fn two_transformers_add_impedance_and_a_weak_grid_limits_the_fault_level() {
        let mut net = network();
        net.second = Some(SeriesTransformer { transformer: Transformer { rated_kva: 2000.0, no_load_loss_w: 1500.0, load_loss_w: 18_000.0, night_disconnect: false }, uk_pct: 8.0, x_over_r: 8.0 });
        net.mid_kv = Some(10.0);
        net.grid_short_circuit_mva = Some(250.0);
        let single = study(&project(network()), Some(500.0)).unwrap();
        let two = study(&project(net), Some(500.0)).unwrap();
        assert_eq!(two.stages.len(), 2);
        assert!(two.faults[0].grid_ka.unwrap() < single.faults[0].grid_ka.unwrap());
        assert!(two.plant_bus_rise_pct > single.plant_bus_rise_pct);
        // Point of connection fault level from the grid alone: S_k / (sqrt3 V) * c.
        let pcc = two.faults.last().unwrap();
        assert!((pcc.grid_ka.unwrap() - 1.05 * 250.0 / (3f64.sqrt() * 20.0)).abs() < 1e-9);
        assert!(two.pcc_rise_pct.unwrap() > 0.0 && pcc.total_ka.unwrap() > pcc.grid_ka.unwrap());
        // Absorbing reactive power lowers the rise.
        let mut absorbing = network();
        absorbing.reactive_pct_of_p = -30.0;
        assert!(study(&project(absorbing), Some(500.0)).unwrap().plant_bus_rise_pct < single.plant_bus_rise_pct);
    }

    #[test]
    fn kt_lowers_the_impedance_and_raises_the_fault_current() {
        let mut net = network();
        net.apply_kt = true;
        let with = study(&project(net), Some(500.0)).unwrap();
        let without = study(&project(network()), Some(500.0)).unwrap();
        assert!(with.stages[0].kt < 1.0 && with.faults[0].grid_ka.unwrap() > without.faults[0].grid_ka.unwrap());
    }
}
