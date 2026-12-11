// SPDX-License-Identifier: GPL-3.0-or-later
use super::{bill, bill_with_meter_basis, demand_minimum, Bill};
use crate::energy::Flows;
use serde::{Deserialize, Serialize};
use solarcraft_model::plant::{Consumer, DemandMinimum, ExportCompensation, Tariff};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConsumerBill {
    pub consumer: Option<Consumer>,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub demand_minimum: Option<DemandMinimum>,
    pub bill_without: Bill,
    pub bill_with: Bill,
}

pub(crate) struct Demand<'a> {
    pub consumer: Consumer,
    pub actual: &'a [f32],
    pub reference: &'a [f32],
}

fn add_bill(total: &mut Bill, meter: &Bill) {
    total.energy += meter.energy;
    total.demand += meter.demand;
    total.fixed += meter.fixed;
    total.minimum_charge += meter.minimum_charge;
    total.capacity += meter.capacity;
    total.export_credit += meter.export_credit;
    total.total += meter.total;
    total.import_kwh += meter.import_kwh;
    total.export_kwh += meter.export_kwh;
    if let Some(metering) = &meter.metering {
        let aggregate = total.metering.get_or_insert_with(Default::default);
        aggregate.offset_kwh += metering.offset_kwh;
        aggregate.billed_kwh += metering.billed_kwh;
        aggregate.unused_export_kwh += metering.unused_export_kwh;
        aggregate.excluded_export_kwh += metering.excluded_export_kwh;
        aggregate.minimum_added_kwh += metering.minimum_added_kwh;
        aggregate.energy_credit += metering.energy_credit;
        aggregate.monthly_flat_cost = None;
    }
}

pub(crate) fn production<'a>(tariff: &Tariff, flows: &'a Flows) -> &'a [f32] {
    if tariff.net_metering.as_ref().is_some_and(|terms| terms.use_inverter_net) {
        &flows.inverter_ac_net
    } else {
        &flows.pv_ac
    }
}

/// Allocate common-bus grid energy to consumers by concurrent requested load.
/// Any import outside the load ledger, including grid battery charging, stays on the site bill.
#[cfg(test)]
pub(crate) fn bills(
    tariff: &Tariff,
    demands: &[Demand<'_>],
    flows: &Flows,
    reference: &[f32],
    hours: &[u32],
) -> (Bill, Bill, Vec<ConsumerBill>) {
    bills_with_site_demand(tariff, demands, flows, reference, hours, None)
}

/// Monthly peak demand (kW) of the site meter from its hourly load and import (Wh).
pub(crate) type SitePeaks<'a> = &'a dyn Fn(&[f32], &[f32]) -> [f64; 12];

/// [`bills`] with the site meter's demand and capacity charges taken from `site_peaks` (for
/// example the 15-minute peaks of a metered base load, which stays on the site meter).
pub(crate) fn bills_with_site_demand(
    tariff: &Tariff,
    demands: &[Demand<'_>],
    flows: &Flows,
    reference: &[f32],
    hours: &[u32],
    site_peaks: Option<SitePeaks<'_>>,
) -> (Bill, Bill, Vec<ConsumerBill>) {
    let mut remainder = flows.import.clone();
    let mut export_remainder = flows.export.clone();
    let mut load_remainder = flows.load.clone();
    let mut assigned_fraction = 0.0_f32;
    let mut reference_remainder = reference.to_vec();
    let mut meters = Vec::new();
    let no_exports = vec![0.0; hours.len()];
    for rate in &tariff.consumer_rates {
            let Some(demand) = demands.iter().find(|d| d.consumer == rate.consumer && !d.actual.is_empty()) else { continue; };
            let mut import = Vec::with_capacity(hours.len());
            let mut prior_import = Vec::with_capacity(hours.len());
            for h in 0..hours.len() {
                let total_load = flows.load[h];
                let share = if total_load > 0.0 { (demand.actual[h] / total_load).clamp(0.0, 1.0) } else { 0.0 };
                let after = (flows.grid_to_load[h] * share).clamp(0.0, remainder[h]);
                let before = demand.reference[h].clamp(0.0, reference_remainder[h]);
                remainder[h] -= after;
                reference_remainder[h] -= before;
                load_remainder[h] = (load_remainder[h] - demand.actual[h]).max(0.0);
                import.push(after);
                prior_import.push(before);
            }
            let mut contract = Tariff {
                name: rate.name.clone(), currency: tariff.currency.clone(),
                import_price: rate.import_price, zones: rate.zones.clone(),
                fixed_per_month: rate.fixed_per_month,
                demand_charge_per_kw_month: rate.demand_charge_per_kw_month,
                demand_minimum: rate.demand_minimum.clone(),
                export: ExportCompensation::None, holidays: tariff.holidays.clone(), ..Default::default()
            };
            let with = if let Some(net) = &rate.net_metering {
                contract.export = ExportCompensation::NetMetering { surplus_price: net.surplus_price };
                contract.net_metering = Some(net.terms.clone());
                let fraction = ((net.export_share_pct / 100.0) as f32).min(1.0 - assigned_fraction);
                assigned_fraction += fraction;
                let export: Vec<_> = flows.export.iter().zip(&mut export_remainder).map(|(&metered, available)| {
                    let assigned = (metered * fraction).clamp(0.0, *available);
                    *available -= assigned;
                    assigned
                }).collect();
                let pv: Vec<_> = production(&contract, flows).iter().map(|&wh| wh * fraction).collect();
                bill_with_meter_basis(&contract, &import, &export, hours, &pv, demand.actual)
            } else {
                bill(&contract, &import, &no_exports, hours)
            };
            meters.push(ConsumerBill {
                consumer: Some(rate.consumer.clone()), name: rate.name.clone(),
                demand_minimum: rate.demand_minimum.clone().filter(|_| rate.net_metering.is_none()),
                bill_without: bill(&contract, &prior_import, &no_exports, hours),
                bill_with: with,
            });
    }
    let mut without = bill(tariff, &reference_remainder, &no_exports, hours);
    let site_production: Vec<_> = production(tariff, flows).iter().map(|&wh| wh * (1.0 - assigned_fraction)).collect();
    let mut with = bill_with_meter_basis(tariff, &remainder, &export_remainder, hours, &site_production, &load_remainder);
    if let Some(peaks) = site_peaks {
        super::subhourly_demand::rebill(tariff, &mut without, &peaks(&reference_remainder, &reference_remainder));
        super::subhourly_demand::rebill(tariff, &mut with, &peaks(&load_remainder, &remainder));
    }
    if !meters.is_empty() {
        let site = ConsumerBill {
            consumer: None, name: tariff.name.clone(), bill_without: without.clone(), bill_with: with.clone(),
            demand_minimum: tariff.demand_minimum.clone().filter(|_| !matches!(tariff.export, ExportCompensation::NetMetering { .. })),
        };
        meters.insert(0, site);
        demand_minimum::group_bills(&mut meters);
        without = Bill::default();
        with = Bill::default();
        for meter in &meters {
            add_bill(&mut without, &meter.bill_without);
            add_bill(&mut with, &meter.bill_with);
        }
    }
    (without, with, meters)
}

#[cfg(test)]
mod tests {
    use super::*;
    use solarcraft_model::plant::ConsumerTariff;

    #[test]
    fn one_ordinary_minimum_is_applied_to_consumers_on_a_shared_contract() {
        let minimum = DemandMinimum { annual_charge: 100.0, shared_contract: Some("contract".into()) };
        let tariff = Tariff {
            import_price: 1.0, export: ExportCompensation::None, demand_minimum: Some(minimum.clone()),
            consumer_rates: vec![ConsumerTariff {
                consumer: Consumer::Heating, name: "Heating".into(), import_price: 1.0,
                fixed_per_month: 0.0, demand_charge_per_kw_month: 0.0, zones: None,
                demand_minimum: Some(minimum), catalog_ref: None, net_metering: None,
            }], ..Default::default()
        };
        let flows = Flows {
            load: vec![140_000.0], grid_to_load: vec![70_000.0],
            import: vec![70_000.0], export: vec![0.0], ..Default::default()
        };
        let demand = Demand { consumer: Consumer::Heating, actual: &[40_000.0], reference: &[40_000.0] };
        let (before, after, meters) = bills(&tariff, &[demand], &flows, &[140_000.0], &[0]);
        assert_eq!(before.total, 140.0);
        assert_eq!(after.minimum_charge, 30.0);
        assert_eq!(after.total, 100.0);
        assert_eq!(meters.iter().map(|b| b.bill_with.total).sum::<f64>(), after.total);
    }

    #[test]
    fn consumer_bills_close_to_meter_including_grid_charging_and_export() {
        let tariff = Tariff {
            import_price: 0.3, export: ExportCompensation::Fixed { price: 0.05 },
            consumer_rates: vec![ConsumerTariff {
                consumer: Consumer::ElectricVehicles, name: "EV".into(), import_price: 0.1,
                fixed_per_month: 2.0, demand_charge_per_kw_month: 0.0, demand_minimum: None, zones: None, catalog_ref: None, net_metering: None,
            }], ..Default::default()
        };
        let flows = Flows { load: vec![4000.0, 500.0], grid_to_load: vec![2000.0, 0.0],
            import: vec![2500.0, 0.0], export: vec![0.0, 250.0], ..Default::default() };
        let demand = Demand { consumer: Consumer::ElectricVehicles, actual: &[1000.0, 0.0], reference: &[2000.0, 0.0] };
        let (before, after, meters) = bills(&tariff, &[demand], &flows, &[5000.0, 500.0], &[0, 1]);
        assert_eq!(meters.len(), 2);
        assert_eq!(meters[0].bill_with.import_kwh, 2.0);
        assert_eq!(meters[1].bill_with.import_kwh, 0.5);
        assert_eq!(before.import_kwh, 5.5);
        assert_eq!(after.import_kwh, 2.5);
        assert_eq!(after.fixed, 24.0);
        assert!((after.total - 24.6375).abs() < 1e-10);
        assert!((before.total - 25.25).abs() < 1e-10);
    }

    #[test]
    fn multiple_net_meters_partition_exports_and_apply_individual_minimums() {
        use solarcraft_model::plant::{ConsumerNetMetering, NetMeteringMinimum, NetMeteringPeriod, NetMeteringTerms};
        let terms = NetMeteringTerms { period: NetMeteringPeriod::Annual, rollover: false,
            zone_rates: vec![], savings_degradation: None, credit_cap: None,
            use_inverter_net: false, minimum: None };
        let id = Consumer::Custom("shop".into());
        let tariff = Tariff {
            import_price: 0.3, export: ExportCompensation::NetMetering { surplus_price: 0.0 },
            net_metering: Some(terms.clone()),
            consumer_rates: vec![ConsumerTariff {
                consumer: id.clone(), name: "Shop".into(), import_price: 0.2, fixed_per_month: 0.0,
                demand_charge_per_kw_month: 0.0, demand_minimum: None, zones: None, catalog_ref: None,
                net_metering: Some(ConsumerNetMetering { export_share_pct: 50.0, surplus_price: 0.0,
                    terms: NetMeteringTerms { minimum: Some(NetMeteringMinimum::AnnualCharge { amount: 1.0 }), ..terms } }),
            }], ..Default::default()
        };
        let flows = Flows { load: vec![4000.0], grid_to_load: vec![3000.0], import: vec![3000.0],
            export: vec![4000.0], pv_ac: vec![5000.0], ..Default::default() };
        let demand = Demand { consumer: id, actual: &[2000.0], reference: &[2000.0] };
        let (_, after, meters) = bills(&tariff, &[demand], &flows, &[4000.0], &[0]);
        assert_eq!(after.import_kwh, 3.0);
        assert_eq!(after.export_kwh, 4.0);
        assert_eq!(after.minimum_charge, 1.0);
        assert_eq!(after.total, 1.0);
        assert_eq!(after.metering.unwrap().offset_kwh, 3.0);
        assert!(meters.iter().all(|m| m.bill_with.export_kwh == 2.0));
    }
}
