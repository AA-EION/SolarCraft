// SPDX-License-Identifier: GPL-3.0-or-later
//! Demand charges on 15 or 30-minute peaks (ECO-003).
//!
//! The simulation runs hourly, but a metered load series keeps its native interval. Within an hour the
//! supply from PV and battery (hourly load minus hourly import) is held constant; the grid import of
//! each native step is the part of that step's load the supply does not cover. The step imports are
//! scaled to conserve the hour's import energy, averaged over the demand interval and the month's
//! highest value is the billed peak. The hourly peak is never exceeded in energy terms and is never
//! lower than the hourly import average, so the sub-hourly peak is at least the hourly one.
use super::{demand_charges, local_time, Bill};
use solarcraft_model::plant::Tariff;

/// A metered base-load series at its native interval, kWh per interval from 1 January 00:00 standard time.
#[derive(Clone, Copy)]
pub struct Native<'a> { pub kwh: &'a [f64], pub step_minutes: u32 }

/// The configured demand interval when it can be resolved from this series.
pub fn interval_for(t: &Tariff, native: Option<Native<'_>>) -> Option<u32> {
    let interval = t.capacity.as_ref()?.demand_interval_minutes.filter(|m| matches!(m, 15 | 30))?;
    let n = native?;
    (n.step_minutes > 0 && 60 % n.step_minutes == 0 && interval >= n.step_minutes && interval % n.step_minutes == 0
        && n.kwh.len() == 8760 * (60 / n.step_minutes) as usize).then_some(interval)
}

/// Monthly peaks (kW) of the `interval`-minute average import. `import_wh` and `load_wh` are the
/// hourly flows of each simulated step; `local_hour` maps a step to its hour of the standard-time year.
pub fn monthly_peaks(interval: u32, native: Native<'_>, local_hour: &[u32], load_wh: &[f32], import_wh: &[f32]) -> [f64; 12] {
    let per_hour = (60 / native.step_minutes) as usize;
    let window = (interval / native.step_minutes) as usize;
    let step_h = f64::from(native.step_minutes) / 60.0;
    let mut peaks = [0.0f64; 12];
    let mut sub = vec![0.0; per_hour];
    for (k, &h) in local_hour.iter().enumerate() {
        let hour = h as usize % 8760;
        let load_kwh = f64::from(load_wh.get(k).copied().unwrap_or(0.0)) / 1000.0;
        let import_kwh = (f64::from(import_wh.get(k).copied().unwrap_or(0.0)) / 1000.0).clamp(0.0, load_kwh.max(0.0));
        let month = local_time(h).month as usize - 1;
        if import_kwh <= 0.0 { continue; }
        let chunk = &native.kwh[hour * per_hour..(hour + 1) * per_hour];
        let base_kwh: f64 = chunk.iter().sum();
        let supply = load_kwh - import_kwh;
        let other = load_kwh - base_kwh;
        let mut total = 0.0;
        for (j, v) in chunk.iter().enumerate() { sub[j] = (v / step_h + other - supply).max(0.0); total += sub[j] * step_h; }
        if total > 0.0 { let scale = import_kwh / total; for v in &mut sub { *v *= scale; } } else { sub.iter_mut().for_each(|v| *v = import_kwh); }
        let best = sub.chunks(window).map(|c| c.iter().sum::<f64>() / c.len() as f64).fold(0.0, f64::max);
        peaks[month] = peaks[month].max(best);
    }
    peaks
}

/// Replace the demand and capacity charges of a bill by those of the given monthly peaks.
pub fn rebill(t: &Tariff, bill: &mut Bill, peaks: &[f64; 12]) {
    let (demand, capacity) = demand_charges(t, peaks);
    bill.total += demand + capacity - bill.demand - bill.capacity;
    bill.demand = demand;
    bill.capacity = capacity;
}

#[cfg(test)]
mod tests {
    use super::*;
    use solarcraft_model::plant::CapacityTariff;

    fn tariff(interval: Option<u32>) -> Tariff {
        Tariff { import_price: 0.0, demand_charge_per_kw_month: 10.0, capacity: Some(CapacityTariff { demand_interval_minutes: interval, ..Default::default() }), ..Default::default() }
    }

    /// 15-minute load of 1 kWh per step except one 4 kWh step in hour 5 of January (a 16 kW burst).
    fn series() -> Vec<f64> { let mut v = vec![1.0; 8760 * 4]; v[5 * 4 + 2] = 4.0; v }

    #[test]
    fn fifteen_minute_peak_exceeds_the_hourly_peak_and_matches_a_hand_calculation() {
        let native = series();
        let n = Native { kwh: &native, step_minutes: 15 };
        let hours: Vec<u32> = (0..8760).collect();
        let load: Vec<f32> = native.chunks(4).map(|c| c.iter().sum::<f64>() as f32 * 1000.0).collect();
        // No PV: import equals load. Hour 5 carries 7 kWh; the 15-minute peak is 16 kW.
        let peaks = monthly_peaks(15, n, &hours, &load, &load);
        assert!((peaks[0] - 16.0).abs() < 1e-6, "{peaks:?}");
        assert!((peaks[1] - 4.0).abs() < 1e-6);
        let mut bill = Bill::default();
        rebill(&tariff(Some(15)), &mut bill, &peaks);
        assert!((bill.demand - (16.0 + 11.0 * 4.0) * 10.0).abs() < 1e-6);
        assert!((bill.total - bill.demand).abs() < 1e-9);
        // A 30-minute window averages the burst with its neighbour: (16 + 4) / 2.
        assert!((monthly_peaks(30, n, &hours, &load, &load)[0] - 10.0).abs() < 1e-6);
    }

    #[test]
    fn supply_lowers_the_peak_and_the_hourly_import_energy_is_conserved() {
        let native = series();
        let n = Native { kwh: &native, step_minutes: 15 };
        let hours: Vec<u32> = (0..8760).collect();
        let load: Vec<f32> = native.chunks(4).map(|c| c.iter().sum::<f64>() as f32 * 1000.0).collect();
        // PV covers 3 kW all day: import is the load minus 3 kWh in every hour.
        let import: Vec<f32> = load.iter().map(|l| (l - 3000.0).max(0.0)).collect();
        let peaks = monthly_peaks(15, n, &hours, &load, &import);
        // Hour 5: steps of 4, 4, 16, 4 kW less 3 kW of supply import 1, 1, 13, 1 kW: exactly the 4 kWh imported.
        assert!((peaks[0] - 13.0).abs() < 1e-6, "{peaks:?}");
        assert!((peaks[1] - 1.0).abs() < 1e-6, "{peaks:?}");
        // The import energy of an hour is conserved: with only 1 kWh imported in the burst hour the
        // steps (0, 0, 10, 0 kW) are scaled from 2.5 kWh to 1 kWh, a 4 kW peak.
        let mut partial = import.clone();
        partial[5] = 1000.0;
        assert!((monthly_peaks(15, n, &hours, &load, &partial)[0] - 4.0).abs() < 1e-6);
    }

    #[test]
    fn needs_a_fine_enough_series_and_a_configured_interval() {
        let native = vec![1.0; 8760];
        let hourly = Native { kwh: &native, step_minutes: 60 };
        assert_eq!(interval_for(&tariff(Some(15)), Some(hourly)), None);
        assert_eq!(interval_for(&tariff(None), Some(hourly)), None);
        let fine = vec![0.25; 8760 * 4];
        assert_eq!(interval_for(&tariff(Some(15)), Some(Native { kwh: &fine, step_minutes: 15 })), Some(15));
        assert_eq!(interval_for(&tariff(Some(30)), Some(Native { kwh: &fine, step_minutes: 15 })), Some(30));
        assert_eq!(interval_for(&tariff(Some(15)), None), None);
        assert_eq!(interval_for(&tariff(Some(20)), Some(Native { kwh: &fine, step_minutes: 15 })), None);
    }
}
