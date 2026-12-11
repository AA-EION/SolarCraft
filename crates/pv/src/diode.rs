// SPDX-License-Identifier: GPL-3.0-or-later
//! One- and two-diode module models. De Soto, Klein & Beckman (2006), Solar Energy
//! 80(1):78-88, parameter translation; the implicit diode equation is solved
//! by safeguarded Newton iteration on current, and the MPP by golden-section
//! search refined with Newton on dP/dV.
#![allow(clippy::needless_range_loop)] // index loops are clearer in the small dense solvers below

/// Reference parameters at STC (e.g. from the CEC 6-parameter fit).
#[derive(Debug, Clone, Copy)]
pub struct DeSotoRef {
    pub alpha_sc: f64, // A/°C
    pub a_ref: f64,    // modified ideality factor n·Ns·Vth, V
    pub i_l_ref: f64,
    pub i_o_ref: f64,
    pub r_sh_ref: f64,
    pub r_s: f64,
    pub eg_ref: f64,   // eV, 1.121 for c-Si
    pub d_eg_dt: f64,  // 1/K, -0.0002677 for c-Si
    /// CEC 'Adjust' (%): the temperature coefficient of I_L is alpha_sc·(1 − adjust/100). 0 = plain De Soto.
    pub adjust: f64,
}

#[derive(Debug, Clone, Copy)]
pub struct DiodeParams {
    pub i_l: f64,
    pub i_0: f64,
    /// Recombination saturation current with ideality 2; zero for the CEC model.
    pub i_02: f64,
    pub r_s: f64,
    pub r_sh: f64,
    pub n_ns_vth: f64,
}

const K_EV: f64 = 8.617333262e-5;

/// De Soto parameters at effective irradiance `s` (W/m²) and cell temperature `tc` (°C).
pub fn calcparams_desoto(s: f64, tc: f64, p: &DeSotoRef) -> DiodeParams { calcparams_desoto_k(s, tc, p, K_EV) }

/// [`calcparams_desoto`] with an explicit Boltzmann constant `k` (eV/K) in the saturation current.
fn calcparams_desoto_k(s: f64, tc: f64, p: &DeSotoRef, k: f64) -> DiodeParams {
    let tref = 25.0 + 273.15;
    let tck = tc + 273.15;
    let e_g = p.eg_ref * (1.0 + p.d_eg_dt * (tck - tref));
    let n_ns_vth = p.a_ref * (tck / tref);
    let i_l = s / 1000.0 * (p.i_l_ref + p.alpha_sc * (1.0 - p.adjust / 100.0) * (tck - tref));
    let i_0 = p.i_o_ref * (tck / tref).powi(3) * (p.eg_ref / (k * tref) - e_g / (k * tck)).exp();
    let r_sh = if s > 0.0 { p.r_sh_ref * (1000.0 / s) } else { f64::INFINITY };
    DiodeParams { i_l, i_0, i_02: 0.0, r_s: p.r_s, r_sh, n_ns_vth }
}

impl DiodeParams {
    /// Rescale current at every terminal voltage while preserving the
    /// voltage-axis shape of the original curve.
    pub fn scale_current(self, scale: f64) -> Self {
        Self { i_l: self.i_l * scale, i_0: self.i_0 * scale, i_02: self.i_02 * scale,
            r_s: self.r_s / scale, r_sh: self.r_sh / scale, ..self }
    }

    /// Rescale voltage at every terminal current while preserving the
    /// current-axis shape of the original curve.
    pub fn scale_voltage(self, scale: f64) -> Self {
        Self { r_s: self.r_s * scale, r_sh: self.r_sh * scale, n_ns_vth: self.n_ns_vth * scale, ..self }
    }

    fn junction(&self, voltage: f64) -> (f64, f64) {
        let x = voltage / self.n_ns_vth;
        let ex = x.exp();
        let mut current = self.i_l - self.i_0 * (ex - 1.0) - voltage / self.r_sh;
        let mut slope = -self.i_0 * ex / self.n_ns_vth - self.r_sh.recip();
        if self.i_02 > 0.0 {
            let ex2 = ex.sqrt();
            current -= self.i_02 * (ex2 - 1.0);
            slope -= self.i_02 * ex2 / (2.0 * self.n_ns_vth);
        }
        (current, slope)
    }

    fn residual(&self, v: f64, i: f64) -> (f64, f64) {
        let (current, slope) = self.junction(v + i * self.r_s);
        (current - i, slope * self.r_s - 1.0)
    }

    /// Terminal voltage at current, including reverse voltages before bypass clamping.
    pub fn voltage(&self, current: f64) -> f64 {
        let available = self.i_l - current;
        let (mut lo, mut hi) = if available >= 0.0 {
            (0.0, self.n_ns_vth * (available / self.i_0).ln_1p())
        } else {
            (available * self.r_sh, 0.0)
        };
        let mut v = hi;
        for _ in 0..45 {
            let (junction_current, slope) = self.junction(v);
            let f = junction_current - current;
            if f.abs() <= 1e-11 * (1.0 + current.abs()) { break; }
            if f > 0.0 { lo = v; } else { hi = v; }
            let next = v - f / slope;
            v = if next.is_finite() && next > lo && next < hi { next } else { (lo + hi) / 2.0 };
        }
        v - current * self.r_s
    }

    /// Current at terminal voltage `v` (A).
    pub fn current(&self, v: f64) -> f64 {
        // f(I) is strictly decreasing in I; bracket then Newton with bisection fallback.
        let (mut lo, mut hi) = (-self.i_l.abs() - 10.0, self.i_l + 1.0);
        while self.residual(v, lo).0 < 0.0 { lo = lo * 2.0 - 1.0; }
        while self.residual(v, hi).0 > 0.0 { hi = hi * 2.0 + 1.0; }
        let mut i = (self.i_l - v / self.r_sh).clamp(lo, hi);
        for _ in 0..200 {
            let (f, df) = self.residual(v, i);
            if f > 0.0 { lo = i } else { hi = i }
            let mut n = i - f / df;
            if !(n > lo && n < hi) || !n.is_finite() { n = 0.5 * (lo + hi); }
            if (n - i).abs() <= 1e-13 * (1.0 + i.abs()) { return n; }
            i = n;
        }
        i
    }

    /// Open-circuit voltage (V).
    pub fn voc(&self) -> f64 {
        if self.i_l <= 0.0 { return 0.0; }
        if self.i_02 > 0.0 { return self.voltage(0.0); }
        let (mut lo, mut hi) = (0.0, self.n_ns_vth * ((self.i_l / self.i_0) + 1.0).ln() * 1.5 + 1.0);
        for _ in 0..200 {
            let m = 0.5 * (lo + hi);
            if self.current(m) > 0.0 { lo = m } else { hi = m }
            if hi - lo < 1e-12 { break; }
        }
        0.5 * (lo + hi)
    }

    /// Maximum power point (v_mp, i_mp, p_mp).
    pub fn mpp(&self) -> (f64, f64, f64) {
        let voc = self.voc();
        if voc <= 0.0 { return (0.0, 0.0, 0.0); }
        let p = |v: f64| v * self.current(v);
        let g = (5f64.sqrt() - 1.0) / 2.0;
        let (mut a, mut b) = (0.0, voc);
        let (mut c, mut d) = (b - g * (b - a), a + g * (b - a));
        let (mut pc, mut pd) = (p(c), p(d));
        while b - a > 1e-10 * voc {
            if pc > pd { b = d; d = c; pd = pc; c = b - g * (b - a); pc = p(c); }
            else { a = c; c = d; pc = pd; d = a + g * (b - a); pd = p(d); }
        }
        let v = 0.5 * (a + b);
        let i = self.current(v);
        (v, i, v * i)
    }
}

/// Datasheet values at STC used to fit the De Soto model.
#[derive(Debug, Clone, Copy)]
pub struct Datasheet {
    pub v_oc: f64, pub i_sc: f64, pub v_mp: f64, pub i_mp: f64,
    pub alpha_sc: f64, // A/K
    pub beta_voc: f64, // V/K
    pub cells_in_series: u32,
    /// Temperature coefficient of Pmp, %/K (e.g. −0.35). Required for the CEC fit.
    pub gamma_pmp: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FitError { NoConvergence, InvalidDatasheet }

const T_REF: f64 = 298.15;

#[derive(Debug, Clone, Copy)]
pub struct TwoDiodeRef {
    at_stc: DiodeParams,
    alpha_sc: f64,
}

impl TwoDiodeRef {
    /// Irradiance-scaled photocurrent, low-light shunt correction and saturation
    /// current temperature translation for the diffusion and recombination branches.
    pub fn at(&self, irradiance: f64, tc: f64) -> DiodeParams {
        let base = self.at_stc;
        let t = tc + 273.15;
        let ratio = t / T_REF;
        let eg = 1.17 - 0.000473 * T_REF * T_REF / (636.0 + T_REF);
        let exponent = eg / K_EV * (T_REF.recip() - t.recip());
        let g = (irradiance / 1000.0).max(1e-9);
        DiodeParams {
            i_l: g * (base.i_l + self.alpha_sc * (t - T_REF)).max(0.0),
            i_0: base.i_0 * ratio.powi(3) * exponent.exp(),
            i_02: base.i_02 * ratio.powf(2.5) * (exponent / 2.0).exp(),
            r_s: base.r_s,
            r_sh: base.r_sh * (0.5 + 0.5 / g),
            n_ns_vth: base.n_ns_vth * ratio,
        }
    }
}

/// Fit a physical two-diode circuit to the STC short-circuit, open-circuit
/// and MPP anchors. Fix idealities at 1 and 2. Because these anchors do not
/// uniquely determine Rs, prefer a solution with 10% of diode current at
/// the MPP in the recombination branch. Temperatures and voltages are in SI.
pub fn fit_two_diode(d: &Datasheet) -> Result<TwoDiodeRef, FitError> {
    let (voc, isc, vmp, imp) = (d.v_oc, d.i_sc, d.v_mp, d.i_mp);
    if d.cells_in_series == 0 || ![voc, isc, vmp, imp, d.alpha_sc].iter().all(|x| x.is_finite())
        || !(voc > vmp && vmp > 0.0 && isc > imp && imp > 0.0) {
        return Err(FitError::InvalidDatasheet);
    }
    let thermal = f64::from(d.cells_in_series) * K_EV * T_REF;
    let activation = |v: f64, n: f64| (v / (n * thermal)).exp_m1();
    let (e1, e2) = (activation(voc, 1.0), activation(voc, 2.0));
    if !e1.is_finite() || !e2.is_finite() { return Err(FitError::InvalidDatasheet); }
    let max_series = ((voc - vmp) / imp).min(vmp / imp);
    let mut best: Option<(f64, DiodeParams)> = None;
    for sample in 0..=1024 {
        let rs = max_series * (sample as f64 / 1025.0);
        let xsc = isc * rs;
        let xmp = vmp + imp * rs;
        let (s1, s2) = (activation(xsc, 1.0) / e1, activation(xsc, 2.0) / e2);
        let (m1, m2) = (activation(xmp, 1.0) / e1, activation(xmp, 2.0) / e2);
        let matrix = [
            [1.0 - s1, 1.0 - s2, voc - xsc],
            [1.0 - m1, 1.0 - m2, voc - xmp],
            [(m1 + e1.recip()) / thermal, (m2 + e2.recip()) / (2.0 * thermal), 1.0],
        ];
        // dP/dV = 0 with the series drop included in the terminal derivative.
        let Some([j1, j2, shunt]) = solve_n(matrix, [isc, imp, imp / (vmp - imp * rs)]) else { continue };
        if ![j1, j2, shunt].iter().all(|x| x.is_finite() && *x > 0.0) { continue; }
        let score = ((j2 * m2) / (j1 * m1 + j2 * m2) - 0.1).abs();
        let p = DiodeParams { i_l: j1 + j2 + voc * shunt, i_0: j1 / e1, i_02: j2 / e2, r_s: rs, r_sh: shunt.recip(), n_ns_vth: thermal };
        if best.is_none_or(|(old, _)| score < old) { best = Some((score, p)); }
    }
    let (_, at_stc) = best.ok_or(FitError::NoConvergence)?;
    Ok(TwoDiodeRef { at_stc, alpha_sc: d.alpha_sc })
}

/// Fit De Soto reference parameters to datasheet values by solving the five
/// equations of De Soto et al. (2006) (short circuit, open circuit, MPP,
/// dP/dV = 0 at MPP, open circuit at Tref + 2 K). Unknowns are solved in
/// scaled form (ln I0, ln Rsh) with a damped Newton (Levenberg–Marquardt) step.
pub fn fit_desoto(d: &Datasheet) -> Result<DeSotoRef, FitError> {
    if !(d.v_oc > d.v_mp && d.v_mp > 0.0 && d.i_sc > d.i_mp && d.i_mp > 0.0 && d.cells_in_series > 0) {
        return Err(FitError::InvalidDatasheet);
    }
    let (eg_ref, d_eg_dt, tref) = (1.121, -0.0002677, 298.15);
    let a0 = 1.5 * K_EV * tref * d.cells_in_series as f64;
    let io0 = d.i_sc * (-d.v_oc / a0).exp();
    let rs0 = ((a0 * ((d.i_sc - d.i_mp) / io0).ln_1p() - d.v_mp) / d.i_mp).max(1e-3);
    // x = [IL, ln Io, Rs, ln Rsh, a]
    let mut x = [d.i_sc, io0.ln(), rs0, 100f64.ln(), a0];
    let res = |x: &[f64; 5]| -> [f64; 5] {
        let (il, io, rs, rsh, a) = (x[0], x[1].exp(), x[2], x[3].exp(), x[4]);
        let e = ((d.v_mp + d.i_mp * rs) / a).exp();
        let t2 = tref + 2.0;
        let voc2 = 2.0 * d.beta_voc + d.v_oc;
        let a2 = a * t2 / tref;
        let il2 = il + d.alpha_sc * 2.0;
        let eg2 = eg_ref * (1.0 + d_eg_dt * 2.0);
        let io2 = io * (t2 / tref).powi(3) * ((eg_ref / tref - eg2 / t2) / K_EV).exp();
        [
            (d.i_sc - il + io * (d.i_sc * rs / a).exp_m1() + d.i_sc * rs / rsh) / d.i_sc,
            (-il + io * (d.v_oc / a).exp_m1() + d.v_oc / rsh) / d.i_sc,
            (d.i_mp - il + io * (e - 1.0) + (d.v_mp + d.i_mp * rs) / rsh) / d.i_sc,
            (d.i_mp - d.v_mp * ((io / a) * e + 1.0 / rsh) / (1.0 + (io * rs / a) * e + rs / rsh)) / d.i_sc,
            (-il2 + io2 * (voc2 / a2).exp_m1() + voc2 / rsh) / d.i_sc,
        ]
    };
    let norm = |r: &[f64; 5]| r.iter().map(|v| v * v).sum::<f64>();
    let mut lambda = 1e-3;
    let mut r = res(&x);
    for _ in 0..500 {
        let f0 = norm(&r);
        if f0 < 1e-26 { break; }
        // Numerical Jacobian.
        let mut j = [[0.0; 5]; 5];
        for c in 0..5 {
            let h = 1e-7 * x[c].abs().max(1e-3);
            let mut xp = x; xp[c] += h;
            let rp = res(&xp);
            for k in 0..5 { j[k][c] = (rp[k] - r[k]) / h; }
        }
        // Solve (JᵀJ + λ diag(JᵀJ)) δ = −Jᵀr.
        let mut a = [[0.0; 6]; 5];
        for p in 0..5 {
            for q in 0..5 { a[p][q] = (0..5).map(|k| j[k][p] * j[k][q]).sum(); }
            a[p][5] = -(0..5).map(|k| j[k][p] * r[k]).sum::<f64>();
        }
        let mut improved = false;
        for _ in 0..30 {
            let mut m = a;
            for p in 0..5 { m[p][p] *= 1.0 + lambda; }
            if let Some(dx) = solve5(m) {
                let mut xn = x;
                for c in 0..5 { xn[c] += dx[c]; }
                let rn = res(&xn);
                if xn[2] >= 0.0 && xn[4] > 0.0 && norm(&rn) < f0 && rn.iter().all(|v| v.is_finite()) {
                    x = xn; r = rn; lambda = (lambda * 0.3).max(1e-12); improved = true; break;
                }
            }
            lambda *= 10.0;
        }
        if !improved { break; }
    }
    if norm(&r) > 1e-16 { return Err(FitError::NoConvergence); }
    Ok(DeSotoRef { alpha_sc: d.alpha_sc, a_ref: x[4], i_l_ref: x[0], i_o_ref: x[1].exp(), r_sh_ref: x[3].exp(), r_s: x[2], eg_ref, d_eg_dt, adjust: 0.0 })
}

/// CEC parameters for the unknowns x = [IL, ln Io, Rs, g, a, Adj], with shunt conductance g·Isc/Voc.
fn cec_params(d: &Datasheet, x: &[f64; 6]) -> DeSotoRef {
    let gscale = d.i_sc / d.v_oc;
    DeSotoRef { alpha_sc: d.alpha_sc, a_ref: x[4], i_l_ref: x[0], i_o_ref: x[1].exp(), r_sh_ref: 1.0 / (x[3] * gscale).max(1e-300), r_s: x[2], eg_ref: 1.121, d_eg_dt: -0.0002677, adjust: x[5] }
}

/// Boltzmann constant of SAM's six-parameter solver for the temperature equations (1/11600 eV/K,
/// `ssc/shared/6par_solve.h` and `6par_gamma.h`, BSD-3-Clause); simulation uses [`K_EV`].
const K_SAM_FIT: f64 = 1.0 / 11600.0;

/// The six scaled CEC equations (zero at an exact fit).
fn cec_residuals(d: &Datasheet, x: &[f64; 6]) -> [f64; 6] {
    let (eg_ref, d_eg_dt, tref) = (1.121, -0.0002677, 298.15);
    let pmp_ref = d.v_mp * d.i_mp;
    let gscale = d.i_sc / d.v_oc;
    let (il, io, rs, gsh, a, adj) = (x[0], x[1].exp(), x[2], x[3] * gscale, x[4], x[5]);
    let e = ((d.v_mp + d.i_mp * rs) / a).exp();
    const DT: f64 = 5.0; // SAM 6par_solve.h convention
    let t2 = tref + DT;
    let voc2 = DT * d.beta_voc * (1.0 + adj / 100.0) + d.v_oc;
    let a2 = a * t2 / tref;
    let il2 = il + d.alpha_sc * (1.0 - adj / 100.0) * DT;
    let eg2 = eg_ref * (1.0 + d_eg_dt * DT);
    let io2 = io * (t2 / tref).powi(3) * ((eg_ref / tref - eg2 / t2) / K_SAM_FIT).exp();
    let p = cec_params(d, x);
    let pm = |t: f64| calcparams_desoto_k(1000.0, t, &p, K_SAM_FIT).mpp().2;
    // SAM 6par_gamma.h: mean of 5 K finite differences over 10–50 °C = (P50 − P10)/40 K.
    let gamma = (pm(50.0) - pm(10.0)) / 40.0 / pmp_ref * 100.0;
    [
        (d.i_sc - il + io * (d.i_sc * rs / a).exp_m1() + d.i_sc * rs * gsh) / d.i_sc,
        (-il + io * (d.v_oc / a).exp_m1() + d.v_oc * gsh) / d.i_sc,
        (d.i_mp - il + io * (e - 1.0) + (d.v_mp + d.i_mp * rs) * gsh) / d.i_sc,
        (d.i_mp - d.v_mp * ((io / a) * e + gsh) / (1.0 + (io * rs / a) * e + rs * gsh)) / d.i_sc,
        (-il2 + io2 * (voc2 / a2).exp_m1() + voc2 * gsh) / d.i_sc,
        (gamma - d.gamma_pmp) / 10.0,
    ]
}

/// CEC six-parameter fit (Dobos 2012, J. Sol. Energy Eng. 134(2)): the five
/// De Soto equations with alpha_sc·(1 − Adj/100) and beta_voc·(1 + Adj/100) in
/// the open-circuit temperature equation, plus a sixth equation matching the
/// datasheet gamma_pmp (central difference at ±1 K). Always solvable for
/// datasheets the 5-parameter fit rejects as inconsistent.
/// Multi-start search for an exact six-equation CEC solution: the best point, its squared
/// residual norm, and the start points used.
type CecSearch = (Option<([f64; 6], f64)>, Vec<[f64; 6]>);

fn cec_search(d: &Datasheet) -> CecSearch {
    let tref = 298.15;
    let gscale = d.i_sc / d.v_oc;
    let res = |x: &[f64; 6]| cec_residuals(d, x);
    let mut best: Option<([f64; 6], f64)> = None;
    // First start: SAM's mono-Si initial guess (ssc/shared/6par_solve.h, BSD-3);
    // then generic restarts covering half-cut (doubled N_s) modules.
    let ns = d.cells_in_series as f64;
    let sam_a = (0.027 * ns - 0.0172).clamp(0.1, 10.0);
    let sam_io = (d.i_sc * (-d.v_oc / sam_a).exp()).clamp(1e-15, 1e-9);
    let sam_rs = (0.32 * (d.v_oc - d.v_mp) / d.i_mp).clamp(0.02, 60.0);
    let sam_rsh = 4.92 * d.v_oc / (d.i_sc - d.i_mp);
    let mut starts = vec![[d.i_sc, sam_io.ln(), sam_rs, 1.0 / sam_rsh / gscale, sam_a, 0.0]];
    // Catalog cell counts are sometimes implausible for the voltage (all cells of a shingled or
    // parallel layout); then also start from the series count implied by about 0.62 V per cell.
    let per_cell = d.v_oc / ns;
    let mut counts = vec![ns];
    if !(0.4..=0.9).contains(&per_cell) { counts.push((d.v_oc / 0.62).round().max(1.0)); }
    for (nfac, &ns) in [1.5, 1.2, 1.0, 0.75, 0.6, 1.8, 2.2].iter().flat_map(|f| counts.iter().map(move |n| (*f, n))) {
        for adj0 in [0.0, 10.0, -10.0] {
            let a0 = nfac * K_EV * tref * ns;
            let io0 = d.i_sc * (-d.v_oc / a0).exp();
            let rs0 = ((a0 * ((d.i_sc - d.i_mp) / io0).ln_1p() - d.v_mp) / d.i_mp).clamp(1e-3, 1.0);
            starts.push([d.i_sc, io0.ln(), rs0, 0.01, a0, adj0]);
        }
    }
    let restarts = starts.clone();
    for x0 in starts {
        let (x, n) = levenberg_marquardt(x0, &res, cec_feasible);
        if n.is_finite() && best.is_none_or(|(_, b)| n < b) { best = Some((x, n)); }
        if n < 1e-14 { break; }
    }
    (best, restarts)
}

fn cec_feasible(x: &[f64; 6]) -> bool { x[2] >= 0.0 && x[3] >= 0.0 && x[4] > 0.0 && x[5].abs() < 200.0 }

pub fn fit_cec(d: &Datasheet) -> Result<(DeSotoRef, FitReport), FitError> {
    if !(d.v_oc > d.v_mp && d.v_mp > 0.0 && d.i_sc > d.i_mp && d.i_mp > 0.0 && d.cells_in_series > 0 && d.gamma_pmp < 0.0) {
        return Err(FitError::InvalidDatasheet);
    }
    let tref = 298.15;
    let mk = |x: &[f64; 6]| cec_params(d, x);
    let res = |x: &[f64; 6]| cec_residuals(d, x);
    let feasible = cec_feasible;
    let (best, restarts) = cec_search(d);
    let (mut x, n) = best.ok_or(FitError::NoConvergence)?;
    if n >= 1e-14 {
        // SAM's solver (ssc/shared/6par_solve.h, BSD-3) raises the short-circuit current by 1 % up
        // to five times when the datasheet has no exact solution; its published parameter sets
        // carry that raised current, so do the same before the fallbacks below.
        for step in 1..=5 {
            let raised = Datasheet { i_sc: d.i_sc * 1.01f64.powi(step), ..*d };
            if let (Some((y, m)), _) = cec_search(&raised) {
                if m < 1e-14 {
                    let p = cec_params(&raised, &y);
                    return Ok((p, FitReport::evaluate(d, &p, false)));
                }
            }
        }
        // No exact six-equation solution. Fallback 1: keep the STC point and
        // gamma_pmp exact with Adjust = 0 (five unknowns, five equations) and
        // let the open-circuit temperature coefficient float (reported).
        let res5 = |y: &[f64; 5]| { let r = res(&[y[0], y[1], y[2], y[3], y[4], 0.0]); [r[0], r[1], r[2], r[3], r[5]] };
        let feas5 = |y: &[f64; 5]| y[2] >= 0.0 && y[3] >= 0.0 && y[4] > 0.0;
        let mut found = false;
        for nfac in [1.5, 1.2, 1.0, 0.75, 0.6, 1.8] {
            let a0 = nfac * K_EV * tref * d.cells_in_series as f64;
            let io0 = d.i_sc * (-d.v_oc / a0).exp();
            let rs0 = ((a0 * ((d.i_sc - d.i_mp) / io0).ln_1p() - d.v_mp) / d.i_mp).clamp(1e-3, 1.0);
            let (y, n5) = levenberg_marquardt([d.i_sc, io0.ln(), rs0, 0.01, a0], &res5, feas5);
            if n5 < 1e-14 { x = [y[0], y[1], y[2], y[3], y[4], 0.0]; found = true; break; }
        }
        if !found {
            // Fallback 2: keep the STC open-circuit and maximum-power points and the temperature
            // equations, and let the short-circuit current give way (as SAM's published parameter
            // sets do for such datasheets).
            let relaxed = |x: &[f64; 6]| { let r = res(x); [r[0] * 1e-2, r[1] * 1e3, r[2] * 1e3, r[3] * 1e3, r[4], r[5]] };
            let stc_held = |x: &[f64; 6]| { let r = res(x); r[1].abs() < 1e-7 && r[2].abs() < 1e-7 && r[3].abs() < 1e-7 && r[0].abs() < 0.1 };
            let norm = |r: [f64; 6]| r.iter().map(|v| v * v).sum::<f64>();
            let mut pick: Option<([f64; 6], f64)> = None;
            for x0 in std::iter::once(x).chain(restarts.iter().copied()) {
                let (y, _) = levenberg_marquardt(x0, &relaxed, feasible);
                let n = norm(relaxed(&y));
                if stc_held(&y) && pick.is_none_or(|(_, b)| n < b) { pick = Some((y, n)); }
            }
            if let Some((y, _)) = pick { x = y; found = true; }
        }
        if !found {
            // Fallback 3: weighted least squares holding the STC point hardest.
            let weighted = |x: &[f64; 6]| { let r = res(x); [r[0] * 1e3, r[1] * 1e3, r[2] * 1e3, r[3] * 1e3, r[4], r[5]] };
            x = levenberg_marquardt(x, &weighted, feasible).0;
        }
    }
    let p = mk(&x);
    let report = FitReport::evaluate(d, &p, n < 1e-14);
    Ok((p, report))
}

/// How well fitted parameters reproduce the datasheet. `exact` means all six
/// equations were solved; otherwise the parameters are the best physically
/// valid least-squares compromise and the errors below should be shown.
#[derive(Debug, Clone, Copy)]
pub struct FitReport { pub exact: bool, pub pmp_rel_err: f64, pub voc_rel_err: f64, pub isc_rel_err: f64, pub gamma_abs_err: f64, /// V/K
    pub beta_voc_abs_err: f64 }

impl FitReport {
    fn evaluate(d: &Datasheet, p: &DeSotoRef, exact: bool) -> Self {
        let stc = calcparams_desoto(1000.0, 25.0, p);
        let pm = |t: f64| calcparams_desoto(1000.0, t, p).mpp().2;
        let pmp = pm(25.0);
        FitReport {
            exact,
            pmp_rel_err: (pmp - d.v_mp * d.i_mp) / (d.v_mp * d.i_mp),
            voc_rel_err: (stc.voc() - d.v_oc) / d.v_oc,
            isc_rel_err: (stc.current(0.0) - d.i_sc) / d.i_sc,
            gamma_abs_err: (pm(50.0) - pm(10.0)) / 40.0 / (d.v_mp * d.i_mp) * 100.0 - d.gamma_pmp,
            beta_voc_abs_err: (calcparams_desoto(1000.0, 26.0, p).voc() - calcparams_desoto(1000.0, 24.0, p).voc()) / 2.0 - d.beta_voc,
        }
    }
    /// Usable without warning: STC errors < 0.1 %, gamma within 0.02 %/K, beta_voc within 15 %.
    pub fn acceptable(&self, d: &Datasheet) -> bool {
        self.exact || (self.pmp_rel_err.abs() < 1e-3 && self.voc_rel_err.abs() < 1e-3 && self.isc_rel_err.abs() < 1e-3 && self.gamma_abs_err.abs() < 0.02 && self.beta_voc_abs_err.abs() < 0.15 * d.beta_voc.abs())
    }
}

fn levenberg_marquardt<const N: usize>(mut x: [f64; N], res: &impl Fn(&[f64; N]) -> [f64; N], feasible: impl Fn(&[f64; N]) -> bool) -> ([f64; N], f64) {
    let norm = |r: &[f64; N]| r.iter().map(|v| v * v).sum::<f64>();
    let mut r = res(&x);
    let mut lambda = 1e-3;
    for _ in 0..300 {
        let f0 = norm(&r);
        if f0 < 1e-24 { break; }
        let mut j = [[0.0; N]; N];
        for c in 0..N {
            let h = 1e-7 * x[c].abs().max(1e-3);
            let mut xp = x; xp[c] += h;
            let rp = res(&xp);
            for k in 0..N { j[k][c] = (rp[k] - r[k]) / h; }
        }
        let mut jtj = [[0.0; N]; N];
        let mut jtr = [0.0; N];
        for p in 0..N {
            for q in 0..N { jtj[p][q] = (0..N).map(|k| j[k][p] * j[k][q]).sum(); }
            jtr[p] = -(0..N).map(|k| j[k][p] * r[k]).sum::<f64>();
        }
        let mut improved = false;
        for _ in 0..30 {
            let mut m = jtj;
            for p in 0..N { m[p][p] *= 1.0 + lambda; m[p][p] += 1e-30; }
            if let Some(dx) = solve_n(m, jtr) {
                let mut xn = x;
                for c in 0..N { xn[c] += dx[c]; }
                if feasible(&xn) {
                    let rn = res(&xn);
                    if rn.iter().all(|v| v.is_finite()) && norm(&rn) < f0 {
                        x = xn; r = rn; lambda = (lambda * 0.3).max(1e-12); improved = true; break;
                    }
                }
            }
            lambda *= 10.0;
        }
        if !improved { break; }
    }
    (x, norm(&r))
}

fn solve_n<const N: usize>(mut m: [[f64; N]; N], mut b: [f64; N]) -> Option<[f64; N]> {
    for c in 0..N {
        let p = (c..N).max_by(|&a, &q| m[a][c].abs().total_cmp(&m[q][c].abs()))?;
        if !m[p][c].is_finite() || m[p][c].abs() < 1e-300 { return None; }
        m.swap(c, p); b.swap(c, p);
        for r in 0..N {
            if r != c {
                let f = m[r][c] / m[c][c];
                for k in c..N { m[r][k] -= f * m[c][k]; }
                b[r] -= f * b[c];
            }
        }
    }
    let mut x = [0.0; N];
    for c in 0..N { x[c] = b[c] / m[c][c]; }
    Some(x)
}

fn solve5(mut m: [[f64; 6]; 5]) -> Option<[f64; 5]> {
    for c in 0..5 {
        let p = (c..5).max_by(|&a, &b| m[a][c].abs().partial_cmp(&m[b][c].abs()).unwrap())?;
        if m[p][c].abs() < 1e-300 { return None; }
        m.swap(c, p);
        for r in 0..5 {
            if r != c {
                let f = m[r][c] / m[c][c];
                for k in c..6 { m[r][k] -= f * m[c][k]; }
            }
        }
    }
    let mut x = [0.0; 5];
    for c in 0..5 { x[c] = m[c][5] / m[c][c]; }
    Some(x)
}

#[cfg(test)]
mod tests {
    use super::*;

    // Two datasheets from the public CEC module list (names omitted) with the parameters SAM
    // publishes for them: [IL, Io, Rs, Rsh, a, Adjust].
    const CONSISTENT: (Datasheet, [f64; 6]) = (Datasheet { v_oc: 43.99, i_sc: 5.17, v_mp: 36.63, i_mp: 4.78, alpha_sc: 0.002146, beta_voc: -0.159068, cells_in_series: 72, gamma_pmp: -0.5072 },
        [5.175703, 1.149158e-09, 0.316688, 287.102203, 1.981696, 16.057121]);
    const INCONSISTENT: (Datasheet, [f64; 6]) = (Datasheet { v_oc: 46.1, i_sc: 9.02, v_mp: 36.5, i_mp: 8.77, alpha_sc: 0.007874, beta_voc: -0.18984, cells_in_series: 72, gamma_pmp: -0.4273 },
        [9.39754, 4.919447e-10, 0.454679, 377.967865, 1.948433, -9.934871]);

    fn unknowns(d: &Datasheet, sam: [f64; 6]) -> [f64; 6] { [sam[0], sam[1].ln(), sam[2], 1.0 / sam[3] / (d.i_sc / d.v_oc), sam[4], sam[5]] }

    #[test]
    fn cec_equations_use_the_sam_solver_temperature_constant() {
        let (d, sam) = CONSISTENT;
        let r = cec_residuals(&d, &unknowns(&d, sam));
        // The open-circuit temperature equation vanishes at SAM's parameters (it does not with k = 8.617e-5).
        assert!(r[4].abs() < 1e-5 && r[1].abs() < 1e-5 && r[2].abs() < 1e-5, "{r:?}");
        let (p, report) = fit_cec(&d).unwrap();
        assert!(report.exact);
        assert!((p.a_ref / sam[4] - 1.0).abs() < 0.005 && (p.r_s / sam[2] - 1.0).abs() < 0.02, "{p:?}");
    }

    #[test]
    fn datasheets_without_an_exact_solution_raise_the_short_circuit_current_like_sam() {
        let (d, sam) = INCONSISTENT;
        // SAM's parameters for this datasheet miss its short-circuit current by about 4 %.
        assert!(cec_residuals(&d, &unknowns(&d, sam))[0].abs() > 0.03);
        let (p, report) = fit_cec(&d).unwrap();
        assert!(!report.exact && report.pmp_rel_err.abs() < 1e-9 && report.voc_rel_err.abs() < 1e-6, "{report:?}");
        assert!(report.isc_rel_err > 0.009 && report.isc_rel_err < 0.052, "{report:?}");
        let stc = |q: &DeSotoRef, g: f64, t: f64| calcparams_desoto(g, t, q).mpp().2;
        let published = DeSotoRef { alpha_sc: d.alpha_sc, a_ref: sam[4], i_l_ref: sam[0], i_o_ref: sam[1], r_sh_ref: sam[3], r_s: sam[2], eg_ref: 1.121, d_eg_dt: -0.0002677, adjust: sam[5] };
        for (g, t) in [(1000.0, 25.0), (800.0, 45.0), (200.0, 25.0), (1000.0, 60.0)] {
            assert!((stc(&p, g, t) / stc(&published, g, t) - 1.0).abs() < 0.005, "{g} {t}");
        }
    }

    #[test]
    fn two_diode_fits_stc_and_remains_monotone_at_low_irradiance() {
        let d = Datasheet { v_oc: 36.1, i_sc: 7.7, v_mp: 28.3, i_mp: 7.07, alpha_sc: 0.0026,
            beta_voc: -0.12, cells_in_series: 60, gamma_pmp: -0.4 };
        let reference = fit_two_diode(&d).unwrap();
        let stc = reference.at(1000.0, 25.0);
        let (v, i, _) = stc.mpp();
        assert!(stc.i_02 > 0.0);
        assert!((stc.voc() - d.v_oc).abs() < 1e-8);
        assert!((stc.current(0.0) - d.i_sc).abs() < 1e-8);
        assert!((v - d.v_mp).abs() < 1e-5 && (i - d.i_mp).abs() < 1e-5);
        let hot = reference.at(1000.0, 60.0);
        assert!(hot.voc() < stc.voc() && hot.mpp().2 < stc.mpp().2);
        let dim = reference.at(150.0, 25.0);
        assert!(dim.voc() < stc.voc());
        let curve: Vec<_> = (0..=20).map(|step| dim.current(dim.voc() * step as f64 / 20.0)).collect();
        assert!(curve.windows(2).all(|pair| pair[0] > pair[1]));
        assert!((dim.voltage(dim.current(20.0)) - 20.0).abs() < 1e-8);
        let scaled = dim.scale_voltage(0.995);
        let (v, i, power) = dim.mpp();
        assert!((scaled.current(0.995 * v) - i).abs() < 1e-9);
        assert!((scaled.mpp().2 - 0.995 * power).abs() < 1e-9);
    }

    #[test]
    fn fit_reproduces_datasheet_point() {
        // Generic 72-cell mono module (illustrative values).
        let d = Datasheet { v_oc: 48.9, i_sc: 10.6, v_mp: 40.4, i_mp: 9.9, alpha_sc: 0.0053, beta_voc: -0.140, cells_in_series: 72, gamma_pmp: -0.36 };
        let p = fit_desoto(&d).unwrap();
        let (v, i, pmp) = calcparams_desoto(1000.0, 25.0, &p).mpp();
        assert!((pmp - d.v_mp * d.i_mp).abs() / (d.v_mp * d.i_mp) < 1e-6, "pmp {pmp}");
        assert!((v - d.v_mp).abs() < 1e-3 && (i - d.i_mp).abs() < 1e-4);
        assert!((calcparams_desoto(1000.0, 25.0, &p).voc() - d.v_oc).abs() < 1e-6);
        let (c, rep) = fit_cec(&d).unwrap();
        assert!(rep.exact);
        let pm = |t: f64, k: f64| calcparams_desoto_k(1000.0, t, &c, k).mpp().2;
        assert!((pm(25.0, K_EV) - d.v_mp * d.i_mp).abs() < 1e-6);
        // gamma_pmp is exact in the solver's convention and within 0.005 %/K when simulated.
        assert!(((pm(50.0, K_SAM_FIT) - pm(10.0, K_SAM_FIT)) / 40.0 / pm(25.0, K_SAM_FIT) * 100.0 - d.gamma_pmp).abs() < 1e-5);
        assert!(((pm(50.0, K_EV) - pm(10.0, K_EV)) / 40.0 / pm(25.0, K_EV) * 100.0 - d.gamma_pmp).abs() < 5e-3);
    }
}

/// Cell topology PV*SOL's two-diode model assumes for a module: series cells from
/// Voc / 0.6 V rounded half to even and made even, unless the declared count is within
/// four of it; parallel strings by exact divisibility of the declared count.
pub fn pvsol_topology(v_oc: f64, declared_cells: u32) -> (u32, u32) {
    let estimate = (v_oc / 0.6).round_ties_even() as i64;
    let estimate = if estimate % 2 != 0 { estimate - 1 } else { estimate }.max(1) as u32;
    let series = if declared_cells.abs_diff(estimate) < 5 { declared_cells } else { estimate };
    let parallel = if series > 0 && declared_cells.is_multiple_of(series) { declared_cells / series } else { 1 };
    (series.max(1), parallel.max(1))
}

/// PV*SOL's two-diode eligibility path: fit with [`pvsol_topology`] first and, for a
/// half-cell module whose first topology fails, retry with half the declared cells in
/// series and the strings that divide the declared count.
pub fn fit_two_diode_pvsol_module(d: &Datasheet, declared_cells: u32, half_cell: bool) -> Result<TwoDiodeRef, FitError> {
    let (series, parallel) = pvsol_topology(d.v_oc, declared_cells);
    let first = fit_two_diode_pvsol(d, series, parallel);
    if first.is_ok() || !half_cell || declared_cells < 2 { return first; }
    let series = declared_cells / 2;
    fit_two_diode_pvsol(d, series, if declared_cells.is_multiple_of(series) { declared_cells / series } else { 1 })
}

/// PV*SOL's preferred standard-parameter two-diode fit (2026 R4, as documented in the
/// private behaviour specification; independent implementation). Anchors are
/// normalised to one cell; idealities 1 and 2. For Rs = 0.1 mΩ, 0.2 mΩ, … (< 0.1 Ω)
/// solve the short-circuit, MPP and slope equations for Is₁, Is₂ and 1/Rp, where the
/// slope condition uses Imp/Vmp at the terminal voltage. The third Rs with
/// 0 < Is₂ < 10⁻⁵ A and Rp > 0 is used if Is₁ ≥ 0 and Rp ≤ 500 Ω.
pub fn fit_two_diode_pvsol(d: &Datasheet, series: u32, parallel: u32) -> Result<TwoDiodeRef, FitError> {
    if series == 0 || parallel == 0 || !(d.v_oc > d.v_mp && d.v_mp > 0.0 && d.i_sc > d.i_mp && d.i_mp > 0.0) || d.alpha_sc < 0.0 {
        return Err(FitError::InvalidDatasheet);
    }
    let (ns, np) = (f64::from(series), f64::from(parallel));
    let (voc, vmp, isc, imp) = (d.v_oc / ns, d.v_mp / ns, d.i_sc / np, d.i_mp / np);
    let ut = K_EV * T_REF;
    let e = |x: f64, m: f64| (x / (m * ut)).exp_m1();
    let mut found = 0;
    for step in 1..1000 {
        let rs = f64::from(step) * 1e-4;
        let (xsc, xmp) = (isc * rs, vmp + imp * rs);
        let matrix = [
            [e(voc, 1.0) - e(xsc, 1.0), e(voc, 2.0) - e(xsc, 2.0), voc - xsc],
            [e(voc, 1.0) - e(xmp, 1.0), e(voc, 2.0) - e(xmp, 2.0), voc - xmp],
            [e(xmp, 1.0) / ut, e(xmp, 2.0) / (2.0 * ut), 1.0],
        ];
        let Some([is1, is2, g]) = solve_n(matrix, [isc, imp, imp / vmp]) else { continue };
        if !(is2 > 0.0 && is2 < 1e-5 && g > 0.0) { continue; }
        found += 1;
        if found < 3 { continue; }
        let rp = g.recip();
        if is1 < 0.0 || rp > 500.0 { return Err(FitError::NoConvergence); }
        let iph = is1 * e(voc, 1.0) + is2 * e(voc, 2.0) + voc * g;
        let at_stc = DiodeParams { i_l: iph * np, i_0: is1 * np, i_02: is2 * np, r_s: rs * ns / np, r_sh: rp * ns / np, n_ns_vth: ut * ns };
        return Ok(TwoDiodeRef { at_stc, alpha_sc: d.alpha_sc });
    }
    Err(FitError::NoConvergence)
}

#[cfg(test)]
mod pvsol_fit_tests {
    use super::*;
    /// The documented reference case: 60-cell 200 Wp module, Voc 36.1 V, Isc 7.7 A,
    /// Vmp 28.3 V, Imp 7.07 A → third accepted Rs 7 mΩ per cell, Rp 2.7471415847 Ω,
    /// Is₂ 6.6293009136e-6 A.
    #[test]
    fn reproduces_the_documented_reference_fit() {
        let d = Datasheet { v_oc: 36.1, i_sc: 7.7, v_mp: 28.3, i_mp: 7.07, alpha_sc: 0.0026, beta_voc: -0.12, cells_in_series: 60, gamma_pmp: -0.4 };
        assert_eq!(pvsol_topology(36.1, 60), (60, 1));
        let f = fit_two_diode_pvsol(&d, 60, 1).unwrap();
        let p = f.at(1000.0, 25.0);
        assert!((p.r_s / 60.0 - 0.007).abs() < 1e-12, "Rs {}", p.r_s / 60.0);
        // Boltzmann/charge constants differ by CODATA edition; allow 1 ppm.
        assert!((p.r_sh / 60.0 / 2.7471415847 - 1.0).abs() < 1e-6, "Rp {}", p.r_sh / 60.0);
        assert!((p.i_02 / 6.6293009136e-6 - 1.0).abs() < 1e-5, "Is2 {}", p.i_02);
        let (_, _, pmp) = p.mpp();
        assert!((pmp - 200.144).abs() < 0.05, "Pmp {pmp}");
    }

    /// A 156 half-cell module whose Voc estimate (92 cells) fails is retried as 78 × 2.
    #[test]
    fn half_cell_modules_retry_with_half_the_declared_cells() {
        let d = Datasheet { v_oc: 56.09, i_sc: 14.46, v_mp: 46.55, i_mp: 13.75, alpha_sc: 0.00651, beta_voc: -0.14, cells_in_series: 78, gamma_pmp: -0.29 };
        assert_eq!(pvsol_topology(d.v_oc, 156), (92, 1));
        assert!(fit_two_diode_pvsol(&d, 92, 1).is_err());
        assert!(fit_two_diode_pvsol_module(&d, 156, false).is_err());
        let fit = fit_two_diode_pvsol_module(&d, 156, true).unwrap();
        let stc = fit.at(1000.0, 25.0);
        assert!((stc.mpp().2 - 640.0).abs() < 1.0);
        // The low-light shunt rise lowers relative efficiency at 200 W/m².
        let relative = fit.at(200.0, 25.0).mpp().2 * 5.0 / stc.mpp().2;
        assert!((0.95..0.99).contains(&relative), "{relative}");
    }
}


/// Bulk check of the CEC fit against SAM's published parameters (SIM-007). The CSV holds one
/// module per row: index, Voc, Isc, Vmp, Imp, alpha_sc (A/K), beta_voc (V/K), gamma_pmp (%/K),
/// cells in series, then SSC maximum power at 1000 W/m² 25 °C, 800/45, 200/25 and 1000/60.
/// The module list is not part of the repository; run with
/// `SOLARCRAFT_CEC_CSV=path cargo test --release -p solarcraft-pv cec_list -- --ignored --nocapture`.
#[cfg(test)]
mod cec_list {
    use super::*;

    #[test]
    #[ignore = "needs an exported CEC module list"]
    fn cec_list_fit_rate_and_mpp_agreement() {
        let Ok(path) = std::env::var("SOLARCRAFT_CEC_CSV") else { return };
        let text = std::fs::read_to_string(path).unwrap();
        let conditions = [(1000.0, 25.0), (800.0, 45.0), (200.0, 25.0), (1000.0, 60.0)];
        let (mut total, mut fitted, mut acceptable) = (0usize, 0usize, 0usize);
        let mut within = [0usize; 4];
        let mut within5 = [0usize; 4];
        let mut worst = [0.0f64; 4];
        let mut rows = Vec::new();
        // `SOLARCRAFT_CEC_STRIDE=n` checks every n-th module (systematic sample).
        let stride: usize = std::env::var("SOLARCRAFT_CEC_STRIDE").ok().and_then(|s| s.parse().ok()).unwrap_or(1).max(1);
        for line in text.lines().step_by(stride) {
            let v: Vec<f64> = line.split(',').map(|x| x.parse().unwrap()).collect();
            total += 1;
            let d = Datasheet { v_oc: v[1], i_sc: v[2], v_mp: v[3], i_mp: v[4], alpha_sc: v[5], beta_voc: v[6], gamma_pmp: v[7], cells_in_series: v[8] as u32 };
            let Ok((p, report)) = fit_cec(&d) else { continue };
            fitted += 1;
            if report.acceptable(&d) { acceptable += 1; }
            let mut row = format!("{},{},{},{:.6},{:.4},{:.6e},{:.4},{:.4}", v[0], report.exact, report.acceptable(&d), p.a_ref, p.adjust, p.i_o_ref, p.r_s, p.r_sh_ref);
            for (c, &(g, t)) in conditions.iter().enumerate() {
                let ours = calcparams_desoto(g, t, &p).mpp().2;
                let err = (ours / v[9 + c] - 1.0).abs();
                if err <= 1e-3 { within[c] += 1; }
                if err <= 5e-3 { within5[c] += 1; }
                worst[c] = worst[c].max(err);
                row += &format!(",{ours:.6}");
            }
            rows.push(row);
        }
        if let Ok(out) = std::env::var("SOLARCRAFT_CEC_OUT") { std::fs::write(out, rows.join("\n")).unwrap(); }
        let pct = |n: usize| 100.0 * n as f64 / total as f64;
        println!("modules {total}: fitted {:.2} %, acceptable {:.2} %", pct(fitted), pct(acceptable));
        for (c, (g, t)) in conditions.iter().enumerate() { println!("  {g} W/m² {t} °C: MPP within 0.1 % of SSC {:.2} %, within 0.5 % {:.2} %, worst {:.3} %", pct(within[c]), pct(within5[c]), 100.0 * worst[c]); }
    }
}
