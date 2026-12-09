// SPDX-License-Identifier: GPL-3.0-or-later
use super::consumers::ConsumerBill;
use super::Bill;
use solarcraft_model::plant::DemandMinimum;

pub(super) struct Account<'a> {
    minimum: &'a DemandMinimum,
    members: Vec<usize>,
    before: f64,
    after: f64,
}

impl Account<'_> {
    pub(super) fn savings(&self, retention: f64, escalation: f64) -> f64 {
        let charge_before = self.before * escalation;
        let charge_after = (self.before + (self.after - self.before) * retention) * escalation;
        adjustment(self.minimum, charge_before) - adjustment(self.minimum, charge_after)
    }
}

pub(super) fn adjustment(minimum: &DemandMinimum, energy_charge: f64) -> f64 {
    (minimum.annual_charge - energy_charge).max(0.0)
}

pub(super) fn accounts<'a>(meters: impl Iterator<Item = (Option<&'a DemandMinimum>, &'a Bill, &'a Bill)>) -> Vec<Account<'a>> {
    let mut accounts: Vec<Account<'a>> = Vec::new();
    for (index, (minimum, before, after)) in meters.enumerate() {
        let Some(minimum) = minimum.filter(|rule| rule.annual_charge > 0.0) else { continue; };
        let shared = minimum.shared_contract.as_deref().and_then(|id| accounts.iter_mut().find(|a|
            a.minimum.shared_contract.as_deref() == Some(id) && a.minimum.annual_charge == minimum.annual_charge));
        if let Some(account) = shared {
            account.members.push(index);
            account.before += before.energy;
            account.after += after.energy;
        } else {
            accounts.push(Account { minimum, members: vec![index], before: before.energy, after: after.energy });
        }
    }
    accounts
}

/// Each shared supplier contract has one minimum adjustment. Book it to the first
/// participating meter so the displayed individual bills still reconcile to the total.
pub(super) fn group_bills(meters: &mut [ConsumerBill]) {
    let changes: Vec<_> = accounts(meters.iter().map(|m| (m.demand_minimum.as_ref(), &m.bill_without, &m.bill_with)))
        .into_iter().filter(|account| account.members.len() > 1).map(|account| {
            let before = adjustment(account.minimum, account.before);
            let after = adjustment(account.minimum, account.after);
            (account.members, before, after)
        }).collect();
    for (indices, before, after) in changes {
        for (i, index) in indices.into_iter().enumerate() {
            let meter = &mut meters[index];
            let new_before = if i == 0 { before } else { 0.0 };
            let new_after = if i == 0 { after } else { 0.0 };
            meter.bill_without.total += new_before - meter.bill_without.minimum_charge;
            meter.bill_with.total += new_after - meter.bill_with.minimum_charge;
            meter.bill_without.minimum_charge = new_before;
            meter.bill_with.minimum_charge = new_after;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::consumers::{bills, Demand};
    use super::super::{cash_flow_with_consumers, Plant};
    use super::*;
    use crate::energy::Flows;
    use solarcraft_model::plant::{Consumer, ConsumerTariff, Economics, ExportCompensation, Tariff};

    fn rate(consumer: Consumer, name: &str, floor: f64, shared: Option<&str>) -> ConsumerTariff {
        ConsumerTariff {
            consumer, name: name.into(), import_price: 1.0, fixed_per_month: 0.0, demand_charge_per_kw_month: 0.0,
            demand_minimum: Some(DemandMinimum { annual_charge: floor, shared_contract: shared.map(Into::into) }),
            zones: None, catalog_ref: None, net_metering: None,
        }
    }

    fn separate_meters() -> (Tariff, Flows) {
        let tariff = Tariff {
            import_price: 1.0, export: ExportCompensation::None, import_escalation_pct: 5.0,
            consumer_rates: vec![rate(Consumer::Heating, "Heating", 100.0, None), rate(Consumer::ElectricVehicles, "EV", 50.0, None)],
            ..Default::default()
        };
        let flows = Flows { load: vec![100_000.0], grid_to_load: vec![70_000.0], import: vec![70_000.0],
            export: vec![0.0], ..Default::default() };
        (tariff, flows)
    }

    #[test]
    fn separate_consumer_meters_keep_their_own_floor_and_reconcile_to_the_aggregate() {
        let (tariff, flows) = separate_meters();
        let demands = [
            Demand { consumer: Consumer::Heating, actual: &[40_000.0], reference: &[40_000.0] },
            Demand { consumer: Consumer::ElectricVehicles, actual: &[20_000.0], reference: &[20_000.0] },
        ];
        let (before, after, meters) = bills(&tariff, &demands, &flows, &[100_000.0], &[0]);
        let find = |name: &str| meters.iter().find(|m| m.name == name).unwrap();
        // 70 kWh of grid load is split 40/20/40 by concurrent demand: 28, 14 and 28 kWh.
        assert!((find("Heating").bill_with.energy - 28.0).abs() < 1e-9);
        assert!((find("Heating").bill_with.minimum_charge - 72.0).abs() < 1e-9);
        assert!((find("EV").bill_with.minimum_charge - 36.0).abs() < 1e-9);
        assert!((find("Heating").bill_without.minimum_charge - 60.0).abs() < 1e-9);
        assert!((find("EV").bill_without.minimum_charge - 30.0).abs() < 1e-9);
        assert_eq!(meters.iter().map(|m| m.bill_with.minimum_charge).sum::<f64>(), after.minimum_charge);
        assert_eq!(meters.iter().map(|m| m.bill_without.minimum_charge).sum::<f64>(), before.minimum_charge);
        assert_eq!(meters.iter().map(|m| m.bill_with.total).sum::<f64>(), after.total);
        assert_eq!(meters.iter().map(|m| m.bill_without.total).sum::<f64>(), before.total);
        // Each meter total is its energy plus its own top-up; the aggregate shows both.
        assert!((after.total - (after.energy + 108.0)).abs() < 1e-9);
        assert!((before.total - (before.energy + 90.0)).abs() < 1e-9);
    }

    #[test]
    fn minimum_is_reevaluated_for_every_cash_flow_year() {
        let (tariff, flows) = separate_meters();
        let demands = [
            Demand { consumer: Consumer::Heating, actual: &[40_000.0], reference: &[40_000.0] },
            Demand { consumer: Consumer::ElectricVehicles, actual: &[20_000.0], reference: &[20_000.0] },
        ];
        let (without, with, meters) = bills(&tariff, &demands, &flows, &[100_000.0], &[0]);
        let economics = Economics { horizon_years: 4, degradation_pct_per_year: 10.0, ..Default::default() };
        let plant = Plant { dc_kwp: 5.0, ac_kw: 5.0, battery_kwh: 0.0, pv_ac_kwh: 100.0 };
        let energy: Vec<_> = meters.iter().map(|m| (m.demand_minimum.clone(), m.bill_without.energy, m.bill_with.energy)).collect();
        let result = cash_flow_with_consumers(&tariff, &economics, &plant, without.clone(), with.clone(), meters);
        for year in 1..=4_u32 {
            let degrade = 0.9_f64.powi(year as i32 - 1);
            let escalate = 1.05_f64.powi(year as i32 - 1);
            let expected: f64 = energy.iter().map(|(minimum, before, after)| {
                let projected_after = before + (after - before) * degrade;
                let floor = minimum.as_ref().map_or(0.0, |rule| rule.annual_charge);
                let bill = |energy: f64| energy * escalate + (floor - energy * escalate).max(0.0);
                bill(*before) - bill(projected_after)
            }).sum();
            let got = result.years[year as usize].savings;
            assert!((got - expected).abs() < 1e-9, "year {year}: {got} vs {expected}");
        }
        // Year one reproduces the stated bills exactly.
        assert!((result.years[1].savings - (without.total - with.total)).abs() < 1e-9);
        // The floor is nominal, so escalation shrinks its share of later bills: the
        // top-up falls while energy savings grow, and the two never double count.
        assert!(result.years[4].savings != result.years[1].savings);
        assert!(result.notes.iter().any(|note| note.contains("minimum energy charges")));
    }

    #[test]
    fn shared_contract_only_merges_matching_floors_and_charges_one_adjustment() {
        let mk = |floor: f64, shared: Option<&str>| DemandMinimum { annual_charge: floor, shared_contract: shared.map(Into::into) };
        let bill = |energy: f64| Bill { energy, total: energy, ..Default::default() };
        let (a, b, c) = (mk(100.0, Some("s")), mk(100.0, Some("s")), mk(80.0, Some("s")));
        let (a0, a1, b0, b1, c0, c1) = (bill(30.0), bill(10.0), bill(20.0), bill(5.0), bill(70.0), bill(60.0));
        let accounts = accounts([(Some(&a), &a0, &a1), (Some(&b), &b0, &b1), (Some(&c), &c0, &c1), (None, &a0, &a1)].into_iter());
        assert_eq!(accounts.len(), 2);
        assert_eq!(accounts[0].members, [0, 1]);
        assert_eq!(accounts[1].members, [2]);
        // One 100 floor over 50 kWh before and 15 kWh after, not two separate floors.
        assert_eq!(adjustment(&a, accounts[0].before), 50.0);
        assert_eq!(adjustment(&a, accounts[0].after), 85.0);
        assert!((accounts[0].savings(1.0, 1.0) - (50.0 - 85.0)).abs() < 1e-12);
        // A bill already above the floor never earns a credit.
        assert_eq!(adjustment(&a, 150.0), 0.0);
    }
}
