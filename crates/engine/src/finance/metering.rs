// SPDX-License-Identifier: GPL-3.0-or-later
//! Tariff-zone energy credits and billed demand after settlement.
use super::{import_price, zero, Bill};
use crate::calendar::local_time;
use serde::{Deserialize, Serialize};
use solarcraft_model::plant::{NetMeteringCreditCap, NetMeteringMinimum, NetMeteringPeriod, NetMeteringTerms, Tariff};

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
pub struct MeteringBill {
    pub offset_kwh: f64,
    pub billed_kwh: f64,
    /// Export remaining after offsetting imports, including balances that expired.
    pub unused_export_kwh: f64,
    /// Physical export ineligible for either credit or surplus payout.
    #[serde(default, skip_serializing_if = "zero")]
    pub excluded_export_kwh: f64,
    /// Billable kWh added above actual imports by a monthly minimum.
    #[serde(default, skip_serializing_if = "zero")]
    pub minimum_added_kwh: f64,
    /// Reduction in the energy charge due to kWh credits, excluding surplus payouts.
    pub energy_credit: f64,
    /// Energy costs in calendar order when the meter has one flat price and no exports.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub monthly_flat_cost: Option<[f64; 12]>,
}

#[derive(Clone, Copy, Default)]
struct Energy {
    imported: f64,
    exported: f64,
    produced: f64,
    load: f64,
    gross_cost: f64,
}

fn settle(
    result: &mut MeteringBill,
    period: Energy,
    previous_credit: f64,
    minimum_billed_kwh: f64,
    rate: impl Fn(f64) -> f64,
) -> (f64, f64) {
    let available = period.exported + previous_credit;
    let offset = (period.imported - minimum_billed_kwh).max(0.0).min(available);
    let billed = (period.imported - offset).max(minimum_billed_kwh);
    let cost = billed * rate(billed);
    result.offset_kwh += offset;
    result.billed_kwh += billed;
    result.minimum_added_kwh += (minimum_billed_kwh - period.imported).max(0.0);
    let gross = period.imported.max(minimum_billed_kwh);
    result.energy_credit += gross * rate(gross) - cost;
    (cost, available - offset)
}

fn apply_cap(months: &mut [Energy; 12], terms: &NetMeteringTerms, have_load_basis: bool) -> f64 {
    match terms.credit_cap {
        Some(NetMeteringCreditCap::ProductionPercent { percent }) => {
            let rejected = 1.0 - percent / 100.0;
            months.iter_mut().map(|month| {
                let excluded = (month.produced.max(0.0) * rejected).min(month.exported);
                month.exported -= excluded;
                excluded
            }).sum()
        }
        Some(NetMeteringCreditCap::ArchivedLoadPercent { value }) if have_load_basis => {
            months.iter_mut().enumerate().map(|(index, month)| {
                let retention = terms.savings_degradation.as_ref()
                    .and_then(|curve| curve.retention(index as u32 + 1))
                    .unwrap_or(1.0);
                // PV*SOL subtracts the saved number directly from this month's kWh balance.
                let surplus = month.produced * retention - month.load;
                let excluded = (surplus - value).max(0.0).min(month.exported);
                month.exported -= excluded;
                excluded
            }).sum()
        }
        Some(NetMeteringCreditCap::BankKwh { kwh }) if terms.period == NetMeteringPeriod::Annual => {
            // The annual limit applies to cumulative monthly net energy. Imports
            // in preceding months leave room for the next generation surplus.
            let mut balance = 0.0;
            months.iter_mut().map(|month| {
                let net = month.exported - month.imported;
                balance += net;
                let overflow = (balance - kwh).max(0.0).min(net.max(0.0));
                month.exported -= overflow;
                balance -= overflow;
                overflow
            }).sum()
        }
        _ => 0.0,
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn bill(
    tariff: &Tariff,
    terms: &NetMeteringTerms,
    surplus_price: f64,
    import_wh: &[f32],
    export_wh: &[f32],
    local_hour: &[u32],
    production_wh: &[f32],
    load_wh: &[f32],
) -> Bill {
    let have_load_basis = production_wh.len() == local_hour.len() && load_wh.len() == local_hour.len();
    let prices = tariff.zones.as_ref().map_or(&[][..], |zones| zones.zone_prices.as_slice());
    // The last bucket handles any slot using the ordinary tariff instead of a preset zone.
    let mut by_zone = vec![[Energy::default(); 12]; prices.len() + 1];
    let mut peak = [0.0_f64; 12];
    let mut monthly_cost = [0.0; 12];
    let mut bill = Bill { fixed: tariff.fixed_per_month * 12.0, ..Bill::default() };
    let holiday_flags = tariff.holidays.as_ref().map(|h| h.flags());
    for (k, &hoy) in local_hour.iter().enumerate() {
        let lt = local_time(hoy);
        let month = lt.month as usize - 1;
        let weekday = super::billing_weekday(tariff, lt.day_of_year, lt.weekday, holiday_flags.as_ref());
        let zone = tariff.zones.as_ref()
            .and_then(|z| z.zone(weekday, lt.month - 1, lt.hour))
            .and_then(|code| code.checked_sub(1))
            .map(|i| i as usize)
            .filter(|&i| i < prices.len())
            .unwrap_or(prices.len());
        let imported = f64::from(import_wh.get(k).copied().unwrap_or_default()) / 1000.0;
        let exported = f64::from(export_wh.get(k).copied().unwrap_or_default()) / 1000.0;
        let produced = f64::from(production_wh.get(k).copied().unwrap_or_default()) / 1000.0;
        let slot = &mut by_zone[zone][month];
        slot.imported += imported;
        slot.exported += exported;
        slot.produced += produced;
        slot.load += f64::from(load_wh.get(k).copied().unwrap_or_default()) / 1000.0;
        let cost = imported * import_price(tariff, hoy);
        slot.gross_cost += cost;
        monthly_cost[month] += cost;
        peak[month] = peak[month].max(imported);
        bill.import_kwh += imported;
        bill.export_kwh += exported;
    }
    if tariff.capacity.is_some() { (bill.demand, bill.capacity) = super::demand_charges(tariff, &peak); }
    else { bill.demand = peak.iter().sum::<f64>() * tariff.demand_charge_per_kw_month; }
    let mut metering = MeteringBill::default();
    if bill.export_kwh == 0.0 && prices.len() == 1
        && terms.zone_rates.first().is_some_and(|rate| rate.tiers.len() == 1)
    {
        metering.monthly_flat_cost = Some(monthly_cost);
    }
    for (zone, mut months) in by_zone.into_iter().enumerate() {
        metering.excluded_export_kwh += apply_cap(&mut months, terms, have_load_basis);
        let price = |period: Energy, quantity| {
            if let Some(&flat) = prices.get(zone) {
                terms.rate(zone, flat, quantity)
            } else if period.imported > 0.0 {
                period.gross_cost / period.imported
            } else {
                tariff.import_price
            }
        };
        match terms.period {
            NetMeteringPeriod::Annual => {
                let year = months.into_iter().fold(Energy::default(), |a, b| Energy {
                    imported: a.imported + b.imported,
                    exported: a.exported + b.exported,
                    produced: a.produced + b.produced,
                    load: a.load + b.load,
                    gross_cost: a.gross_cost + b.gross_cost,
                });
                let (cost, unused) = settle(&mut metering, year, 0.0, 0.0, |kwh| price(year, kwh));
                bill.energy += cost;
                metering.unused_export_kwh += unused;
            }
            NetMeteringPeriod::Monthly => {
                let minimum = match terms.minimum {
                    Some(NetMeteringMinimum::MonthlyKwh { kwh }) if zone == 0 => kwh,
                    _ => 0.0,
                };
                let bank_limit = match terms.credit_cap {
                    Some(NetMeteringCreditCap::BankKwh { kwh }) => kwh,
                    _ => f64::INFINITY,
                };
                let mut credit = 0.0;
                for month in months {
                    let (cost, remainder) = settle(&mut metering, month, credit, minimum, |kwh| price(month, kwh));
                    bill.energy += cost;
                    if terms.rollover {
                        credit = remainder.min(bank_limit);
                        metering.excluded_export_kwh += remainder - credit;
                    } else {
                        metering.unused_export_kwh += remainder;
                    }
                }
                metering.unused_export_kwh += credit;
            }
        }
    }
    bill.export_credit = metering.unused_export_kwh * surplus_price;
    metering.unused_export_kwh += metering.excluded_export_kwh;
    if let Some(NetMeteringMinimum::AnnualCharge { amount }) = terms.minimum {
        bill.minimum_charge = (amount - bill.energy).max(0.0);
    }
    bill.total = bill.energy + bill.demand + bill.fixed + bill.minimum_charge + bill.capacity - bill.export_credit;
    bill.metering = Some(metering);
    bill
}

#[cfg(test)]
mod tests {
    use super::*;
    use solarcraft_model::plant::{CatalogTierRate, DegradationArray, ExportCompensation, MeteringDegradation, ZoneSchedule};

    #[test]
    fn annual_metering_is_separate_by_zone_and_tiers_apply_to_net_demand() {
        let mut row = vec![1; 288];
        row[1] = 2;
        let tariff = Tariff {
            export: ExportCompensation::NetMetering { surplus_price: 0.0 },
            net_metering: Some(NetMeteringTerms {
                period: NetMeteringPeriod::Annual,
                rollover: true,
                zone_rates: vec![CatalogTierRate {
                    tiers: vec![[0.0, 100.0, 0.20], [5.0, 100.0, 0.50]],
                    zoning: true,
                    applied_rate: 0.20,
                    unit_scale: 1.0,
                }],
                savings_degradation: None,
                credit_cap: None,
                use_inverter_net: false,
                minimum: None,
            }),
            zones: Some(ZoneSchedule {
                weekday_rows: [0; 7],
                rows: vec![row],
                zone_prices: vec![0.20, 0.70],
                zone_names: vec![],
                time_plus_minutes: None,
                raw_encoded: String::new(),
            }),
            ..Tariff::default()
        };
        // February export offsets January import within zone 1. Zone 2 has only exports.
        let bill = super::super::bill(&tariff, &[10_000.0, 0.0, 0.0], &[0.0, 6000.0, 3000.0], &[0, 1, 744]);
        assert!((bill.energy - 2.0).abs() < 1e-9);
        assert_eq!(bill.export_credit, 0.0);
        let settlement = bill.metering.unwrap();
        assert_eq!(settlement.offset_kwh, 3.0);
        assert_eq!(settlement.billed_kwh, 7.0);
        assert_eq!(settlement.unused_export_kwh, 6.0);
        assert!((settlement.energy_credit - 1.5).abs() < 1e-9);
    }

    #[test]
    fn monthly_credit_carries_forward_only() {
        let mut tariff = Tariff {
            import_price: 0.2,
            export: ExportCompensation::NetMetering { surplus_price: 0.0 },
            net_metering: Some(NetMeteringTerms {
                period: NetMeteringPeriod::Monthly,
                rollover: true,
                zone_rates: vec![],
                savings_degradation: None,
                credit_cap: None,
                use_inverter_net: false,
                minimum: None,
            }),
            ..Tariff::default()
        };
        let hours = [0, 744, 1416];
        let imported = [7000.0, 0.0, 3000.0];
        let exported = [0.0, 8000.0, 0.0];
        let rolling = super::super::bill(&tariff, &imported, &exported, &hours);
        assert!((rolling.energy - 1.4).abs() < 1e-9);
        assert_eq!(rolling.metering.unwrap().unused_export_kwh, 5.0);
        tariff.net_metering.as_mut().unwrap().rollover = false;
        let monthly = super::super::bill(&tariff, &imported, &exported, &hours);
        assert!((monthly.energy - 2.0).abs() < 1e-9);
        assert_eq!(monthly.metering.unwrap().unused_export_kwh, 8.0);
    }

    fn capped_tariff(period: NetMeteringPeriod, credit_cap: NetMeteringCreditCap, minimum: Option<NetMeteringMinimum>) -> Tariff {
        Tariff {
            import_price: 0.2,
            export: ExportCompensation::NetMetering { surplus_price: 0.05 },
            net_metering: Some(NetMeteringTerms {
                period, rollover: true, zone_rates: vec![], savings_degradation: None,
                credit_cap: Some(credit_cap), use_inverter_net: false, minimum,
            }),
            ..Tariff::default()
        }
    }

    #[test]
    fn archived_load_cap_keeps_only_the_allowed_monthly_surplus_in_each_zone() {
        let mut tariff = capped_tariff(NetMeteringPeriod::Annual,
            NetMeteringCreditCap::ArchivedLoadPercent { value: 20.0 }, None);
        let mut row = vec![1; 288];
        row[1] = 2;
        tariff.zones = Some(ZoneSchedule {
            weekday_rows: [0; 7],
            rows: vec![row],
            zone_prices: vec![0.20, 0.30],
            zone_names: vec![],
            time_plus_minutes: None,
            raw_encoded: String::new(),
        });
        tariff.net_metering.as_mut().unwrap().savings_degradation = Some(MeteringDegradation {
            reference_annual_pct: 0.0,
            arrays: vec![DegradationArray { kwp: 1.0, points: vec![(0, 1.0), (1, 0.0)] }],
        });
        let hours = [0, 1, 2, 744, 1416];
        let import = [0.0, 0.0, 10_000.0, 0.0, 60_000.0];
        let export = [55_000.0, 20_000.0, 0.0, 5_000.0, 0.0];
        let production = [100_000.0, 20_000.0, -10_000.0, 50_000.0, 0.0];
        let load = [60_000.0, 0.0, 0.0, 10_000.0, 60_000.0];
        let result = super::super::bill_with_meter_basis(&tariff, &import, &export, &hours, &production, &load);
        let meter = result.metering.unwrap();
        // January zone 1 has 22.5 kWh of signed surplus after retention. February
        // loses its 5 kWh of export. January zone 2 stays below the threshold.
        assert_eq!(result.export_kwh, 80.0);
        assert_eq!(meter.excluded_export_kwh, 7.5);
        assert_eq!((meter.offset_kwh, meter.billed_kwh), (52.5, 17.5));
        assert_eq!(result.export_credit, 1.0);

        let unspecified_load = super::super::bill_with_production(&tariff, &import, &export, &hours, &production);
        assert_eq!(unspecified_load.metering.unwrap().excluded_export_kwh, 0.0);
    }

    fn load_cap_excluded(period: NetMeteringPeriod, value: f64) -> (f64, Bill) {
        let tariff = capped_tariff(period, NetMeteringCreditCap::ArchivedLoadPercent { value }, None);
        // January surplus 40 kWh (exports 55), February deficit (exports 5),
        // March surplus 100 kWh but only 3 kWh actually exported.
        let hours = [0, 744, 1416];
        let export = [55_000.0, 5_000.0, 3_000.0];
        let production = [100_000.0, 10_000.0, 100_000.0];
        let load = [60_000.0, 50_000.0, 0.0];
        let bill = super::super::bill_with_meter_basis(&tariff, &[0.0; 3], &export, &hours, &production, &load);
        (bill.metering.clone().unwrap().excluded_export_kwh, bill)
    }

    #[test]
    fn archived_load_cap_compares_signed_monthly_surplus_with_the_raw_threshold() {
        for period in [NetMeteringPeriod::Monthly, NetMeteringPeriod::Annual] {
            // A zero threshold removes the whole surplus, limited to metered export; the
            // deficit month contributes nothing.
            assert_eq!(load_cap_excluded(period, 0.0).0, 40.0 + 0.0 + 3.0, "{period:?}");
            // The stored number is kWh, not a percentage of load or production.
            assert_eq!(load_cap_excluded(period, 25.0).0, 15.0 + 0.0 + 3.0, "{period:?}");
            assert_eq!(load_cap_excluded(period, 99.0).0, 1.0, "{period:?}");
            assert_eq!(load_cap_excluded(period, 100.0).0, 0.0, "{period:?}");
            assert_eq!(load_cap_excluded(period, 1e6).0, 0.0, "{period:?}");
        }
        // Credited surplus is what survives the cap: 15 + 5 + 0 kWh at 0.05 per kWh.
        let (excluded, bill) = load_cap_excluded(NetMeteringPeriod::Annual, 0.0);
        let meter = bill.metering.unwrap();
        assert_eq!(bill.export_kwh, 63.0);
        assert_eq!(meter.offset_kwh, 0.0);
        assert!((bill.export_credit - 1.0).abs() < 1e-12);
        assert_eq!(meter.unused_export_kwh, 20.0 + excluded);
    }

    #[test]
    fn native_production_percent_cap_ignores_the_load_basis() {
        let tariff = capped_tariff(NetMeteringPeriod::Annual, NetMeteringCreditCap::ProductionPercent { percent: 50.0 }, None);
        let hours = [0, 744];
        let (import, export, production) = ([0.0, 2_000.0], [30_000.0, 0.0], [40_000.0, 0.0]);
        let plain = super::super::bill_with_production(&tariff, &import, &export, &hours, &production);
        let with_load = super::super::bill_with_meter_basis(&tariff, &import, &export, &hours, &production, &[90_000.0, 90_000.0]);
        assert_eq!(plain, with_load);
        assert_eq!(plain.metering.unwrap().excluded_export_kwh, 20.0);
    }

    #[test]
    fn production_cap_uses_pv_generation_and_currency_minimum_tops_up_energy() {
        let tariff = capped_tariff(NetMeteringPeriod::Annual,
            NetMeteringCreditCap::ProductionPercent { percent: 80.0 },
            Some(NetMeteringMinimum::AnnualCharge { amount: 1.2 }));
        let result = super::super::bill_with_production(
            &tariff, &[0.0, 0.0, 3000.0], &[4000.0, 0.0, 0.0], &[0, 1, 744], &[11_000.0, -1000.0, 0.0],
        );
        let meter = result.metering.unwrap();
        assert!((meter.offset_kwh - 2.0).abs() < 1e-9);
        assert!((meter.billed_kwh - 1.0).abs() < 1e-9);
        assert!((meter.excluded_export_kwh - 2.0).abs() < 1e-9);
        assert!((meter.unused_export_kwh - 2.0).abs() < 1e-9);
        assert!((result.energy - 0.2).abs() < 1e-9);
        assert!((result.minimum_charge - 1.0).abs() < 1e-9);
        assert!((result.total - 1.2).abs() < 1e-9);
        assert_eq!(result.export_kwh, 4.0);
        assert_eq!(result.export_credit, 0.0);
    }

    #[test]
    fn annual_bank_caps_cumulative_overflow_before_the_later_deficit() {
        let tariff = capped_tariff(NetMeteringPeriod::Annual,
            NetMeteringCreditCap::BankKwh { kwh: 3.0 }, None);
        let result = super::super::bill(&tariff, &[2000.0, 0.0, 4000.0], &[0.0, 8000.0, 0.0], &[0, 744, 1416]);
        let meter = result.metering.unwrap();
        assert_eq!((meter.offset_kwh, meter.billed_kwh, meter.excluded_export_kwh), (5.0, 1.0, 3.0));
        assert_eq!(meter.unused_export_kwh, 3.0);
        assert_eq!(result.export_credit, 0.0);
    }

    #[test]
    fn monthly_minimum_preserves_credit_for_later_months_and_bills_idle_months() {
        let tariff = capped_tariff(NetMeteringPeriod::Monthly,
            NetMeteringCreditCap::BankKwh { kwh: 1.0 }, Some(NetMeteringMinimum::MonthlyKwh { kwh: 2.0 }));
        let result = super::super::bill(&tariff, &[10_000.0, 3000.0], &[10_000.0, 0.0], &[0, 744]);
        let meter = result.metering.unwrap();
        assert_eq!(result.import_kwh, 13.0);
        assert_eq!((meter.offset_kwh, meter.billed_kwh, meter.minimum_added_kwh), (9.0, 24.0, 20.0));
        assert_eq!((meter.excluded_export_kwh, meter.unused_export_kwh), (1.0, 1.0));
        assert!((result.total - 4.8).abs() < 1e-9);
    }
}
