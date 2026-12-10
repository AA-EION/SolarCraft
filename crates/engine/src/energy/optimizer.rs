// SPDX-License-Identifier: GPL-3.0-or-later
//! Perfect-foresight battery dispatch (optional): dynamic programming over a discretised SOC grid
//! that minimises the electricity bill (import cost minus export revenue plus wear) with hourly prices.
//!
//! The plan is recomputed every 24 h over a rolling horizon (default 48 h) from the actual stored
//! energy, so efficiency differences between this model and the hour-by-hour dispatch only cause
//! small deviations, never an unclosed ledger: the dispatch executes each hour's setpoint through
//! its normal charge and discharge paths. The planner works on the self-consumption allocation.
use solarcraft_model::plant::{ExportCompensation, OptimizedDispatch, Tariff};

/// Hourly import and export prices (currency per kWh), one entry per simulated hour.
#[derive(Debug, Clone, Default)]
pub struct DispatchPrices { pub import: Vec<f64>, pub export: Vec<f64> }

impl DispatchPrices {
    /// Prices of a tariff on the schedule hours of the simulated hours. Net metering exports are
    /// valued at the import price of the hour (offset), fixed exports at the fixed or spot price.
    pub fn from_tariff(t: &Tariff, schedule_hour: &[u32]) -> Self {
        let import: Vec<f64> = schedule_hour.iter().map(|&h| crate::finance::import_price(t, h)).collect();
        let spot = t.spot.as_ref().and_then(|s| s.export.as_deref());
        let export = schedule_hour.iter().zip(&import).map(|(&h, &imp)| match &t.export {
            ExportCompensation::None => 0.0,
            ExportCompensation::Fixed { price } => spot.and_then(|s| s.get(h as usize).copied()).unwrap_or(*price),
            ExportCompensation::NetMetering { .. } => imp,
        }).collect();
        Self { import, export }
    }
}

/// Physical limits seen by the planner, all at the converter terminal (W) or at the cells (Wh).
pub(super) struct Limits {
    /// Dispatchable cell energy (self-consumption allocation), Wh.
    pub window_wh: f64,
    /// Terminal-to-cell and cell-to-terminal efficiencies.
    pub eta_c: f64,
    pub eta_d: f64,
    pub p_charge: f64,
    pub p_discharge: f64,
    pub export_limit: Option<f64>,
}

pub(super) struct Planner<'a> {
    cfg: &'a OptimizedDispatch,
    prices: &'a DispatchPrices,
    /// Forecast surplus of PV over demand per hour (W = Wh per hour), before the battery.
    net: Vec<f64>,
    lim: Limits,
    start: usize,
    /// `values[i][j]`: cost-to-go at hour `start + i` for SOC level `j`.
    values: Vec<Vec<f64>>,
}

const SIDE_STEPS: usize = 12;
/// Tie-break against needless cycling, currency per kWh.
const CHURN: f64 = 1e-6;

impl<'a> Planner<'a> {
    pub fn new(cfg: &'a OptimizedDispatch, prices: &'a DispatchPrices, net: Vec<f64>, lim: Limits) -> Self {
        Self { cfg, prices, net, lim, start: 0, values: vec![] }
    }

    fn levels(&self) -> usize { self.cfg.soc_levels as usize }

    fn hour_cost(&self, k: usize, x: f64) -> f64 {
        let balance = self.net[k] - x;
        let (import, export) = if balance < 0.0 { (-balance, 0.0) } else { (0.0, self.lim.export_limit.map_or(balance, |l| balance.min(l))) };
        let imp = self.prices.import.get(k).copied().unwrap_or(0.0);
        let exp = self.prices.export.get(k).copied().unwrap_or(0.0);
        (import * imp - export * exp) / 1000.0 + x.abs() / 1000.0 * (self.cfg.wear_cost_per_kwh + CHURN)
    }

    /// Cost-to-go (interpolated) of ending the hour with cell energy `s`.
    fn interp(&self, next: &[f64], s: f64) -> f64 {
        let step = self.lim.window_wh / (next.len() - 1) as f64;
        let pos = (s / step).clamp(0.0, (next.len() - 1) as f64);
        let i = (pos.floor() as usize).min(next.len() - 2);
        let frac = pos - i as f64;
        next[i] * (1.0 - frac) + next[i + 1] * frac
    }

    /// Best action (terminal Wh, positive = charge) at hour `k` and stored energy `s`, and its total cost.
    fn best(&self, k: usize, s: f64, next: &[f64]) -> (f64, f64) {
        let lo = (-self.lim.p_discharge).max(-s * self.lim.eta_d);
        let hi = self.lim.p_charge.min((self.lim.window_wh - s) / self.lim.eta_c).max(0.0);
        let lo = lo.min(0.0);
        let surplus = self.net[k];
        let mut best: (f64, f64) = (f64::INFINITY, 0.0);
        let mut try_x = |x: f64| {
            let x = x.clamp(lo, hi);
            let s_next = if x >= 0.0 { s + x * self.lim.eta_c } else { s + x / self.lim.eta_d };
            let total = self.hour_cost(k, x) + self.interp(next, s_next);
            if total < best.0 - 1e-12 || ((total - best.0).abs() <= 1e-12 && x.abs() < best.1.abs()) { best = (total, x); }
        };
        try_x(0.0);
        try_x(surplus);
        try_x(lo);
        try_x(hi);
        for j in 1..=SIDE_STEPS {
            let f = j as f64 / SIDE_STEPS as f64;
            try_x(hi * f);
            try_x(lo * f);
        }
        best
    }

    /// Plan the horizon starting at hour `k0`.
    pub fn replan(&mut self, k0: usize) {
        let n = self.net.len();
        let end = (k0 + self.cfg.horizon_hours as usize).min(n);
        let levels = self.levels();
        let step = self.lim.window_wh / (levels - 1) as f64;
        let mean_import = if end > k0 { self.prices.import[k0.min(self.prices.import.len())..end.min(self.prices.import.len())].iter().sum::<f64>() / (end - k0) as f64 } else { 0.0 };
        let lambda = mean_import.max(0.0);
        let mut values = vec![vec![0.0; levels]; end - k0 + 1];
        for (j, v) in values[end - k0].iter_mut().enumerate() { *v = -lambda * self.lim.eta_d * step * j as f64 / 1000.0; }
        for k in (k0..end).rev() {
            let (done, next) = values.split_at_mut(k - k0 + 1);
            for (j, v) in done[k - k0].iter_mut().enumerate() { *v = self.best(k, step * j as f64, &next[0]).0; }
        }
        self.start = k0;
        self.values = values;
    }

    pub fn covers(&self, k: usize) -> bool { !self.values.is_empty() && k >= self.start && k + 1 - self.start < self.values.len() }

    /// Terminal charge (+) or discharge (-) setpoint for hour `k` given the stored energy `s`, Wh.
    pub fn setpoint(&self, k: usize, s: f64) -> f64 {
        self.best(k, s.clamp(0.0, self.lim.window_wh), &self.values[k + 1 - self.start]).1
    }
}
