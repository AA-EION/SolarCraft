// SPDX-License-Identifier: GPL-3.0-or-later
//! Electricity bills and cash flow.
//!
//! Year 1 bills are computed hour by hour from the simulated grid import and
//! export on the local reference calendar, once with the plant and once for
//! the same consumption without it. Later years scale the plant's bill
//! reduction and export revenue by PV degradation and the tariff escalation
//! rates (the self-consumption share is assumed constant over the years).
//!
//! Cash flow: year 0 carries the net investment (minus any loan payout);
//! years 1..N carry savings and export revenue minus operation and
//! maintenance, replacements and loan annuities. The final year adds the
//! residual value of replacements by remaining life. Net present value
//! discounts year y by (1 + r)^y; LCOE divides discounted lifetime costs by
//! discounted AC energy.
use crate::calendar::local_time;
use serde::{Deserialize, Serialize};
use solarcraft_model::economics::{Incentive, LoanTerms, TaxLosses};
use solarcraft_model::plant::{Economics, ExportCompensation, MeteringDegradation, NetMeteringPeriod, Tariff};

mod metering;
mod demand_minimum;
mod bankability;
mod sensitivity;
pub mod subhourly_demand;
pub use metering::MeteringBill;
pub use bankability::{size_debt, Bankability, CashFlowInputs, DebtSizing, DscrYear};
pub use sensitivity::{reconstruct, sensitivity, Sensitivity, SensitivityCurve, SensitivityPoint, SensitivitySpec, Variable};

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
pub struct Bill {
    pub energy: f64,
    pub demand: f64,
    pub fixed: f64,
    #[serde(default, skip_serializing_if = "zero")]
    pub minimum_charge: f64,
    /// Annual-peak, contracted-capacity and overrun charges (see `CapacityTariff`).
    #[serde(default, skip_serializing_if = "zero")]
    pub capacity: f64,
    pub export_credit: f64,
    pub total: f64,
    pub import_kwh: f64,
    pub export_kwh: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metering: Option<MeteringBill>,
}

fn zero(value: &f64) -> bool { *value == 0.0 }

pub fn import_price(t: &Tariff, hoy: u32) -> f64 { price_in(t, hoy, t.holidays.as_ref().map(|h| h.flags()).as_ref()) }

/// Weekday (0 = Monday) a local hour is billed as; holidays take the calendar's holiday weekday.
pub(crate) fn billing_weekday(t: &Tariff, doy: u32, weekday: u32, holidays: Option<&[bool; 365]>) -> u32 {
    match (&t.holidays, holidays) { (Some(cal), Some(flags)) => if flags.get(doy as usize).copied().unwrap_or(false) { cal.billing_weekday(flags, doy) } else { weekday }, _ => weekday }
}

fn price_in(t: &Tariff, hoy: u32, holidays: Option<&[bool; 365]>) -> f64 {
    if let Some(price) = t.spot.as_ref().and_then(|s| s.import.as_ref()).and_then(|series| series.get(hoy as usize)) { return *price; }
    let lt = local_time(hoy);
    let weekday = billing_weekday(t, lt.day_of_year, lt.weekday, holidays);
    // Zone schedule (hourly demand adapter): weekday row, slot = zero-based month × 24 + hour.
    if let Some(z) = &t.zones { if let Some(p) = z.price(weekday, lt.month - 1, lt.hour) { return p; } }
    let weekend = weekday >= 5;
    for p in &t.tou {
        if !p.months.is_empty() && !p.months.contains(&lt.month) { continue; }
        if (weekend && !p.weekends) || (!weekend && !p.weekdays) { continue; }
        let inside = if p.start_hour <= p.end_hour { lt.hour >= p.start_hour && lt.hour < p.end_hour } else { lt.hour >= p.start_hour || lt.hour < p.end_hour };
        if inside { return p.price; }
    }
    t.import_price
}

/// Monthly demand charge on the (ratcheted) billing demand and the capacity-price charges of a year,
/// from the 12 monthly peaks of the hourly import (kW). Returns (demand charge, capacity charges).
pub(crate) fn demand_charges(t: &Tariff, peaks: &[f64; 12]) -> (f64, f64) {
    let ratchet = t.capacity.as_ref().and_then(|c| c.ratchet).filter(|r| r.pct > 0.0 && r.months > 0);
    let mut demand = 0.0;
    for m in 0..12 {
        let billing = match ratchet {
            // The previous `months` months, wrapping into the preceding year (the year repeats).
            Some(r) => (1..=r.months.min(12) as usize).map(|k| peaks[(m + 12 - k) % 12]).fold(0.0, f64::max) * r.pct / 100.0,
            None => 0.0,
        };
        demand += peaks[m].max(billing) * t.demand_charge_per_kw_month;
    }
    let mut capacity = 0.0;
    if let Some(c) = &t.capacity {
        capacity += peaks.iter().copied().fold(0.0, f64::max) * c.annual_peak_per_kw;
        capacity += c.contracted_kw * c.contracted_price_per_kw_year;
        if c.contracted_kw > 0.0 { capacity += peaks.iter().map(|p| (p - c.contracted_kw).max(0.0)).sum::<f64>() * c.overrun_penalty_per_kw; }
    }
    (demand, capacity)
}

/// Annual bill from hourly import/export (Wh) indexed with their local hours.
pub fn bill(t: &Tariff, import_wh: &[f32], export_wh: &[f32], local_hour: &[u32]) -> Bill {
    bill_with_production(t, import_wh, export_wh, local_hour, export_wh)
}

/// Bill a meter with production as well as grid flows. Generation whose only
/// measured channel is export can use the export series for both. Archived
/// load-basis credit caps require `bill_with_meter_basis`.
pub fn bill_with_production(t: &Tariff, import_wh: &[f32], export_wh: &[f32], local_hour: &[u32], production_wh: &[f32]) -> Bill {
    bill_with_meter_basis(t, import_wh, export_wh, local_hour, production_wh, &[])
}

/// Bill a meter with separate production and gross consumption series in Wh.
pub fn bill_with_meter_basis(
    t: &Tariff, import_wh: &[f32], export_wh: &[f32], local_hour: &[u32],
    production_wh: &[f32], load_wh: &[f32],
) -> Bill {
    if let (Some(terms), ExportCompensation::NetMetering { surplus_price }) = (&t.net_metering, &t.export) {
        return metering::bill(t, terms, *surplus_price, import_wh, export_wh, local_hour, production_wh, load_wh);
    }
    let mut b = Bill { fixed: t.fixed_per_month * 12.0, ..Default::default() };
    let holiday_flags = t.holidays.as_ref().map(|h| h.flags());
    let (mut imp_m, mut exp_m, mut cost_m, mut peak_m) = ([0.0f64; 12], [0.0f64; 12], [0.0f64; 12], [0.0f64; 12]);
    let spot_export = t.spot.as_ref().and_then(|s| s.export.as_deref()).filter(|_| matches!(t.export, ExportCompensation::Fixed { .. }));
    let mut spot_m = [0.0f64; 12];
    for (k, &h) in local_hour.iter().enumerate() {
        let m = local_time(h).month as usize - 1;
        let i = import_wh.get(k).copied().unwrap_or(0.0) as f64 / 1000.0;
        let e = export_wh.get(k).copied().unwrap_or(0.0) as f64 / 1000.0;
        imp_m[m] += i; exp_m[m] += e; cost_m[m] += i * price_in(t, h, holiday_flags.as_ref()); peak_m[m] = peak_m[m].max(i);
        if let Some(prices) = spot_export { spot_m[m] += e * prices.get(h as usize).copied().unwrap_or(0.0); }
    }
    let (billed, capacity) = demand_charges(t, &peak_m);
    b.demand = billed;
    b.capacity = capacity;
    for m in 0..12 {
        b.energy += cost_m[m];
        b.import_kwh += imp_m[m]; b.export_kwh += exp_m[m];
        b.export_credit += match &t.export {
            ExportCompensation::None => 0.0,
            ExportCompensation::Fixed { .. } if spot_export.is_some() => spot_m[m],
            ExportCompensation::Fixed { price } => exp_m[m] * price,
            ExportCompensation::NetMetering { surplus_price } => {
                let avg = if imp_m[m] > 0.0 { cost_m[m] / imp_m[m] } else { t.import_price };
                let offset = exp_m[m].min(imp_m[m]);
                offset * avg + (exp_m[m] - offset) * surplus_price
            }
        };
    }
    if !matches!(t.export, ExportCompensation::NetMetering { .. }) {
        b.minimum_charge = t.demand_minimum.as_ref().map_or(0.0, |rule| demand_minimum::adjustment(rule, b.energy));
    }
    b.total = b.energy + b.demand + b.fixed + b.minimum_charge + b.capacity - b.export_credit;
    b
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct Year {
    pub year: u32,
    pub savings: f64,
    pub export_revenue: f64,
    pub om: f64,
    pub replacements: f64,
    /// Follow-up investments of the year (negative: residual value credited in the last year).
    #[serde(default, skip_serializing_if = "zero")]
    pub follow_up: f64,
    /// Total debt service of all loans (interest plus principal).
    pub loan: f64,
    pub cash_flow: f64,
    pub cumulative: f64,
    pub energy_kwh: f64,
    /// Interest and principal inside `loan` (interest in year 0 is the amount withheld at payout).
    #[serde(default, skip_serializing_if = "zero")]
    pub interest: f64,
    #[serde(default, skip_serializing_if = "zero")]
    pub principal: f64,
    /// Grants and production bonuses received in this year.
    #[serde(default, skip_serializing_if = "zero")]
    pub incentives: f64,
    /// Value-added tax cost (negative: refund) relative to the entered costs.
    #[serde(default, skip_serializing_if = "zero")]
    pub vat: f64,
    #[serde(default, skip_serializing_if = "zero")]
    pub depreciation: f64,
    #[serde(default, skip_serializing_if = "zero")]
    pub taxable_income: f64,
    /// Income tax paid; negative is a refund.
    #[serde(default, skip_serializing_if = "zero")]
    pub tax: f64,
    /// Cash flow before income tax (taxes enabled only).
    #[serde(default, skip_serializing_if = "zero")]
    pub pre_tax_cash_flow: f64,
}

/// Bills under a replacement tariff from `from_year` on.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PhaseResult {
    pub from_year: u32,
    pub name: String,
    pub bill_without: Bill,
    pub bill_with: Bill,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct Finance {
    pub currency: String,
    pub investment: f64,
    pub bill_without: Bill,
    pub bill_with: Bill,
    pub years: Vec<Year>,
    /// Net present value of the cash flow (after income tax when taxes are enabled).
    pub npv: f64,
    pub irr_pct: Option<f64>,
    pub payback_years: Option<f64>,
    pub lcoe_per_kwh: f64,
    pub notes: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub consumers: Vec<ConsumerBill>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub npv_pre_tax: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub irr_pre_tax_pct: Option<f64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub phases: Vec<PhaseResult>,
    /// Debt service coverage and loan cover ratios (only with loans).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bankability: Option<Bankability>,
}

pub(crate) mod consumers;
mod loans;
pub use consumers::ConsumerBill;

#[derive(Debug, Clone, Copy)]
pub struct Plant { pub dc_kwp: f64, pub ac_kw: f64, pub battery_kwh: f64, pub pv_ac_kwh: f64 }

/// Billed results of a replacement tariff.
#[derive(Clone)]
pub(crate) struct PhaseBills { pub from_year: u32, pub tariff: Tariff, pub without: Bill, pub with: Bill, pub consumers: Vec<ConsumerBill> }

fn archived_savings(curve: &MeteringDegradation, months: [f64; 12], year: u32) -> Option<f64> {
    months.into_iter().enumerate().try_fold(0.0, |sum, (month, cost)| {
        let month = month as u32 + 1;
        let first = curve.retention(month).filter(|&retention| retention > 0.0)?;
        let later = curve.retention(month + 12 * (year - 1))?;
        Some(sum + cost * later / first)
    })
}

pub fn cash_flow(t: &Tariff, ec: &Economics, plant: &Plant, without: Bill, with: Bill) -> Finance {
    cash_flow_with_consumers(t, ec, plant, without, with, vec![])
}

pub(crate) fn cash_flow_with_consumers(t: &Tariff, ec: &Economics, plant: &Plant, without: Bill, with: Bill,
    consumers: Vec<ConsumerBill>) -> Finance {
    cash_flow_phased(t, ec, plant, without, with, consumers, vec![])
}

/// Savings and export revenue under one tariff, scaled to any later year.
struct Calc<'a> {
    /// First project year this tariff applies to; its prices are stated for that year.
    start: u32,
    tariff: &'a Tariff,
    base_import: f64,
    accounts: Vec<demand_minimum::Account<'a>>,
    first_minimum_savings: f64,
    export_credit: f64,
    export_kwh: f64,
    fixed_export: bool,
    archived: Option<(&'a MeteringDegradation, [f64; 12])>,
}

impl<'a> Calc<'a> {
    fn new(start: u32, t: &'a Tariff, ec: &Economics, without: &'a Bill, with: &'a Bill, consumers: &'a [ConsumerBill]) -> Self {
        let base_import = without.energy + without.demand + without.fixed + without.minimum_charge + without.capacity
            - (with.energy + with.demand + with.fixed + with.minimum_charge + with.capacity);
        let accounts = if consumers.is_empty() {
            let ordinary = t.demand_minimum.as_ref().filter(|_| !matches!(t.export, ExportCompensation::NetMetering { .. }));
            demand_minimum::accounts(std::iter::once((ordinary, without, with)))
        } else {
            demand_minimum::accounts(consumers.iter().map(|m| (m.demand_minimum.as_ref(), &m.bill_without, &m.bill_with)))
        };
        let first_minimum_savings: f64 = accounts.iter().map(|a| a.savings(1.0, 1.0)).sum();
        let archived = t.net_metering.as_ref().filter(|_| t.consumer_rates.is_empty() && start == 1)
            .filter(|terms| terms.period == NetMeteringPeriod::Annual && terms.minimum.is_none()
                && terms.credit_cap.is_none() && with.energy <= 1e-9 && with.export_credit == 0.0)
            .and_then(|terms| terms.savings_degradation.as_ref())
            .filter(|curve| curve.reference_annual_pct == ec.degradation_pct_per_year)
            .zip(without.metering.as_ref().and_then(|meter| meter.monthly_flat_cost))
            .filter(|(curve, months)| archived_savings(curve, *months, 1).is_some_and(|x| (x - base_import).abs() <= 1e-6));
        let fixed_export = matches!(t.export, ExportCompensation::Fixed { .. }) && t.consumer_rates.iter().all(|r| r.net_metering.is_none());
        Calc { start, tariff: t, base_import, accounts, first_minimum_savings, export_credit: with.export_credit, export_kwh: with.export_kwh,
               fixed_export, archived }
    }

    fn savings(&self, year: u32, degradation: f64) -> f64 {
        let esc_i = (1.0 + self.tariff.import_escalation_pct / 100.0).powi((year - self.start) as i32);
        self.archived.and_then(|(curve, months)| archived_savings(curve, months, year))
            .map_or_else(|| (self.base_import - self.first_minimum_savings) * degradation * esc_i
                + self.accounts.iter().map(|a| a.savings(degradation, esc_i)).sum::<f64>(), |savings| savings * esc_i)
    }

    fn export_revenue(&self, year: u32, degradation: f64) -> f64 {
        let change = self.tariff.export_changes.iter().rev().find(|c| year > c.after_year).filter(|_| self.fixed_export);
        match change {
            Some(c) => self.export_kwh * degradation * c.price * (1.0 + c.escalation_pct / 100.0).powi((year - c.after_year - 1) as i32),
            None => self.export_credit * degradation * (1.0 + self.tariff.export_escalation_pct / 100.0).powi((year - self.start) as i32),
        }
    }
}

/// Income tax for one year's taxable result; losses are refunded or carried forward.
fn income_tax(rate_pct: f64, taxable: f64, losses: TaxLosses, carry: &mut f64) -> f64 {
    let rate = rate_pct / 100.0;
    match losses {
        TaxLosses::Offset => rate * taxable,
        TaxLosses::CarryForward if taxable < 0.0 => { *carry -= taxable; 0.0 }
        TaxLosses::CarryForward => { let used = carry.min(taxable); *carry -= used; rate * (taxable - used) }
    }
}

pub(crate) fn cash_flow_phased(t: &Tariff, ec: &Economics, plant: &Plant, without: Bill, with: Bill,
    consumers: Vec<ConsumerBill>, later: Vec<PhaseBills>) -> Finance {
    cash_flow_phased_with(t, ec, plant, without, with, consumers, later, None)
}

/// As [`cash_flow_phased`]. With `yield_factors` (the lifetime energy table, SIM-013) the savings,
/// export revenue and energy of each year use the table's ratios to the first-year balance instead of
/// the single degradation factor.
#[allow(clippy::too_many_arguments)]
pub(crate) fn cash_flow_phased_with(t: &Tariff, ec: &Economics, plant: &Plant, without: Bill, with: Bill,
    consumers: Vec<ConsumerBill>, later: Vec<PhaseBills>, yield_factors: Option<&crate::lifetime::YieldFactors>) -> Finance {
    let mut notes = vec![];
    let investment = ec.cost_fixed + ec.cost_per_kwp * plant.dc_kwp + ec.cost_per_battery_kwh * plant.battery_kwh;
    let inv_repl = if ec.inverter_replacement_cost > 0.0 { ec.inverter_replacement_cost } else { 120.0 * plant.ac_kw };
    let bat_repl = if plant.battery_kwh <= 0.0 { 0.0 } else if ec.battery_replacement_cost > 0.0 { ec.battery_replacement_cost } else { 0.6 * ec.cost_per_battery_kwh * plant.battery_kwh };
    if ec.inverter_replacement_cost <= 0.0 { notes.push(format!("Inverter replacement cost estimated at 120 per kW AC ({inv_repl:.0}).")); }
    let r = ec.discount_rate_pct / 100.0;
    let n = ec.horizon_years;
    let mut calcs = vec![Calc::new(1, t, ec, &without, &with, &consumers)];
    calcs.extend(later.iter().filter(|p| p.from_year > 1).map(|p| Calc::new(p.from_year, &p.tariff, ec, &p.without, &p.with, &p.consumers)));
    let calc_for = |year: u32| calcs.iter().rev().find(|c| year >= c.start).unwrap_or(&calcs[0]);
    // Loans: the single legacy loan and the list.
    let loan_terms: Vec<LoanTerms> = ec.loan.iter().map(LoanTerms::from).chain(ec.loans.iter().cloned()).collect();
    // Operating items shared by the loan sculpting pass and the cash-flow loop.
    let replacements = |y: u32| -> f64 {
        let mut repl = 0.0;
        if ec.inverter_replacement_year > 0 && y.is_multiple_of(ec.inverter_replacement_year) && y < n { repl += inv_repl; }
        if ec.battery_replacement_year > 0 && y.is_multiple_of(ec.battery_replacement_year) && y < n { repl += bat_repl; }
        // Residual value of the latest replacement at the end of the period (remaining-life share).
        if y == n {
            for (life, cost) in [(ec.inverter_replacement_year, inv_repl), (ec.battery_replacement_year, bat_repl)] {
                if life > 0 && life < n { let last = (n - 1) / life * life; let rem = (last + life).saturating_sub(n) as f64 / life as f64; repl -= cost * rem; }
            }
        }
        repl
    };
    let follow_up_at = |y: u32| -> f64 {
        ec.follow_ups.iter().map(|f| {
            (if f.year == y { f.cost() } else { 0.0 }) - if y == n && f.year <= n { f.cost() * f.residual_share(n) } else { 0.0 }
        }).sum()
    };
    let om_at = |y: u32| investment * ec.om_pct_of_investment / 100.0 * (1.0 + ec.om_escalation_pct / 100.0).powi(y as i32 - 1)
        + ec.component_om.cost(y, plant.dc_kwp, plant.battery_kwh);
    let degradation_factors = |y: u32| match yield_factors.filter(|f| y as usize <= f.pv.len()) {
        Some(f) => (f.savings[y as usize - 1], f.export[y as usize - 1], f.pv[y as usize - 1]),
        None => { let d = (1.0 - ec.degradation_pct_per_year / 100.0).powi(y as i32 - 1); (d, d, d) }
    };
    // Taxes.
    let tax = &ec.tax;
    let taxes_on = tax.enabled;
    let vat = if taxes_on { tax.vat_pct / 100.0 } else { 0.0 };
    let vat_effect = |x: f64| match (taxes_on, tax.costs_include_vat, tax.vat_recoverable) {
        (true, false, false) => x * vat,
        (true, true, true) => -x * vat / (1.0 + vat),
        _ => 0.0,
    };
    let grant_at = |year: u32, taxable: bool| -> f64 {
        ec.incentives.iter().map(|i| match i {
            Incentive::InvestmentGrant { amount, year: at, taxable: tx, .. } if *at == year && *tx == taxable => *amount,
            _ => 0.0,
        }).sum()
    };
    let bonus_at = |year: u32, energy_kwh: f64| -> f64 {
        ec.incentives.iter().map(|i| match i {
            Incentive::ProductionBonus { price_per_kwh, from_year, to_year, escalation_pct, .. } if (*from_year..=*to_year).contains(&year) =>
                energy_kwh * price_per_kwh * (1.0 + escalation_pct / 100.0).powi((year - from_year) as i32),
            _ => 0.0,
        }).sum()
    };
    let has_incentives = !ec.incentives.is_empty();
    let cfads_for_sculpting: Vec<f64> = if loan_terms.iter().any(|l| matches!(l.repayment, solarcraft_model::economics::Repayment::Sculpted { .. })) {
        (1..=n).map(|y| {
            let (d_savings, d_export, d_energy) = degradation_factors(y);
            let calc = calc_for(y);
            let mut cf = calc.savings(y, d_savings) + calc.export_revenue(y, d_export) - om_at(y) - replacements(y) - follow_up_at(y);
            if has_incentives {
                cf += grant_at(y, false) + grant_at(y, true) + bonus_at(y, plant.pv_ac_kwh * d_energy);
            }
            cf - vat_effect(om_at(y) + replacements(y) + follow_up_at(y))
        }).collect()
    } else { vec![] };
    let schedules: Vec<loans::Schedule> = loan_terms.iter().map(|l| loans::schedule_with_cfads(l, investment, n, &cfads_for_sculpting)).collect();
    let payout: f64 = schedules.iter().map(|s| s.payout).sum();
    let withheld: f64 = schedules.iter().map(|s| s.withheld).sum();
    let vat0 = vat_effect(investment);
    let depreciation = if taxes_on {
        let base = (investment + vat0 - ec.subsidy - grant_at(0, false)).max(0.0);
        tax.depreciation.schedule(base)
    } else { vec![] };
    let mut carry = 0.0;
    let mut years = vec![];
    let grants0 = if has_incentives { grant_at(0, false) + grant_at(0, true) } else { 0.0 };
    let mut cf0 = -(investment - ec.subsidy) + payout;
    let mut year0 = Year { year: 0, interest: withheld, incentives: grants0, ..Default::default() };
    let mut pv_cost = investment - ec.subsidy;
    if has_incentives { cf0 += grants0; pv_cost -= grants0; }
    if taxes_on {
        cf0 -= vat0; pv_cost += vat0;
        let taxable = grant_at(0, true) - withheld;
        let paid = income_tax(tax.rate_pct(0), taxable, tax.losses, &mut carry);
        year0.vat = vat0; year0.taxable_income = taxable; year0.tax = paid; year0.pre_tax_cash_flow = cf0;
        cf0 -= paid;
    }
    year0.cash_flow = cf0; year0.cumulative = cf0;
    years.push(year0);
    let mut pv_energy = 0.0;
    let mut cum = cf0;
    for y in 1..=n {
        let (d_savings, d_export, d_energy) = degradation_factors(y);
        let calc = calc_for(y);
        let savings = calc.savings(y, d_savings);
        let export_revenue = calc.export_revenue(y, d_export);
        let om = om_at(y);
        let repl = replacements(y);
        let follow_up: f64 = follow_up_at(y);
        let (mut loan, mut interest, mut principal) = (0.0, 0.0, 0.0);
        for s in &schedules {
            let flow = s.years[y as usize - 1];
            loan += flow.payment; interest += flow.interest; principal += flow.principal;
        }
        let mut cf = savings + export_revenue - om - repl - follow_up - loan;
        let disc = (1.0 + r).powi(y as i32);
        let energy = plant.pv_ac_kwh * d_energy;
        pv_cost += (om + repl + follow_up) / disc;
        pv_energy += energy / disc;
        let mut row = Year { year: y, savings, export_revenue, om, replacements: repl, follow_up, loan, energy_kwh: energy, interest, principal, ..Default::default() };
        let bonus = if has_incentives { bonus_at(y, energy) } else { 0.0 };
        if has_incentives {
            let grants = grant_at(y, false) + grant_at(y, true);
            row.incentives = grants + bonus;
            cf += row.incentives;
            pv_cost -= grants / disc;
        }
        if taxes_on {
            let spent = vat_effect(om + repl + follow_up);
            let dep = depreciation.get(y as usize - 1).copied().unwrap_or(0.0);
            let taxable = savings + export_revenue + bonus + grant_at(y, true) - (om + vat_effect(om)) - (repl + vat_effect(repl)) - (follow_up + vat_effect(follow_up)) - interest - dep;
            let paid = income_tax(tax.rate_pct(y), taxable, tax.losses, &mut carry);
            cf -= spent;
            pv_cost += spent / disc;
            row.vat = spent; row.depreciation = dep; row.taxable_income = taxable; row.tax = paid; row.pre_tax_cash_flow = cf;
            cf -= paid;
        }
        cum += cf;
        row.cash_flow = cf; row.cumulative = cum;
        years.push(row);
    }
    let npv: f64 = years.iter().map(|y| y.cash_flow / (1.0 + r).powi(y.year as i32)).sum();
    let irr_pct = irr(&years.iter().map(|y| y.cash_flow).collect::<Vec<_>>()).map(|x| x * 100.0);
    let payback_years = years.windows(2).find(|w| w[0].cumulative < 0.0 && w[1].cumulative >= 0.0)
        .map(|w| (w[1].year - 1) as f64 + (-w[0].cumulative) / w[1].cash_flow.max(1e-9));
    let (npv_pre_tax, irr_pre_tax_pct) = if taxes_on {
        let flows: Vec<f64> = years.iter().map(|y| y.pre_tax_cash_flow).collect();
        (Some(flows.iter().enumerate().map(|(y, c)| c / (1.0 + r).powi(y as i32)).sum()), irr(&flows).map(|x| x * 100.0))
    } else { (None, None) };
    if calcs[0].archived.is_some() {
        notes.push("Net-metering savings use the saved module degradation curve by month and the first-year settled bill.".into());
    } else if with.metering.is_some() {
        notes.push("Cash flow scales first-year net-metering savings using import escalation and PV degradation.".into());
    }
    if yield_factors.is_some() { notes.push("Savings, export revenue and energy follow the lifetime energy table (PV degradation and battery fade), not a single degradation factor.".into()); }
    if !schedules.is_empty() { notes.push("Cash flow is shown for the owner's equity: loan payout in year 0, debt service in later years.".into()); }
    if calcs.iter().any(|c| !c.accounts.is_empty()) { notes.push("Annual minimum energy charges are reapplied to each projected bill at the specified nominal amount.".into()); }
    if taxes_on {
        notes.push("Net present value, internal rate of return and payback use cash flows after income tax; the pre-tax values are reported separately. Entered costs are treated as ".to_string()
            + if tax.costs_include_vat { "gross (VAT included)." } else { "net of VAT." });
    }
    if calcs.len() > 1 { notes.push("Later tariff phases apply from their start year; their prices are stated for that year and escalate from there.".into()); }
    let debt: f64 = schedules.iter().map(|s| s.payout + s.withheld).sum();
    let rate = if debt > 0.0 { schedules.iter().zip(&loan_terms).map(|(s, l)| (s.payout + s.withheld) * l.rate_pct).sum::<f64>() / debt } else { 0.0 };
    let bankability = bankability::compute(&years, debt, rate);
    let phases = later.iter().filter(|p| p.from_year > 1).map(|p| PhaseResult { from_year: p.from_year, name: p.tariff.name.clone(), bill_without: p.without.clone(), bill_with: p.with.clone() }).collect();
    Finance { currency: t.currency.clone(), investment, bill_without: without, bill_with: with, years, npv, irr_pct, payback_years,
              lcoe_per_kwh: if pv_energy > 0.0 { pv_cost / pv_energy } else { 0.0 }, notes, consumers, npv_pre_tax, irr_pre_tax_pct, phases, bankability }
}

/// Internal rate of return by bisection; None without a sign change.
pub fn irr(cf: &[f64]) -> Option<f64> {
    let npv = |r: f64| cf.iter().enumerate().map(|(y, c)| c / (1.0 + r).powi(y as i32)).sum::<f64>();
    let (mut lo, mut hi) = (-0.99, 1.0);
    let (flo, fhi) = (npv(lo), npv(hi));
    if flo.signum() == fhi.signum() { return None; }
    for _ in 0..200 { let m = 0.5 * (lo + hi); if npv(m).signum() == flo.signum() { lo = m } else { hi = m } }
    Some(0.5 * (lo + hi))
}

#[cfg(test)]
mod tests {
    use super::*;
    use solarcraft_model::economics::Taxes;
    #[test]
    fn demand_minimum_is_an_energy_floor_and_is_reapplied_in_cash_flow() {
        use solarcraft_model::plant::DemandMinimum;
        let tariff = Tariff {
            import_price: 1.0, fixed_per_month: 5.0, demand_charge_per_kw_month: 2.0,
            import_escalation_pct: 50.0,
            export: ExportCompensation::Fixed { price: 2.0 },
            demand_minimum: Some(DemandMinimum { annual_charge: 100.0, shared_contract: None }),
            ..Default::default()
        };
        let before = bill(&tariff, &[120_000.0], &[0.0], &[0]);
        let after = bill(&tariff, &[80_000.0], &[10_000.0], &[0]);
        assert_eq!(before.minimum_charge, 0.0);
        assert_eq!(after.minimum_charge, 20.0);
        assert_eq!(after.total, 80.0 + 160.0 + 60.0 + 20.0 - 20.0);
        let econ = Economics { horizon_years: 2, degradation_pct_per_year: 0.0, ..Default::default() };
        let result = cash_flow(&tariff, &econ, &Plant { dc_kwp: 10.0, ac_kw: 10.0, battery_kwh: 0.0,
            pv_ac_kwh: 100.0 }, before, after);
        assert_eq!(result.years[1].savings, 100.0);
        assert_eq!(result.years[2].savings, 180.0);
    }
    fn legacy_case(ec: Economics) -> Finance {
        let tariff = Tariff { import_escalation_pct: 3.0, export_escalation_pct: 1.0, ..Default::default() };
        let without = Bill { energy: 1200.0, fixed: 60.0, total: 1260.0, import_kwh: 4000.0, ..Default::default() };
        let with = Bill { energy: 300.0, fixed: 60.0, export_credit: 210.0, total: 150.0, import_kwh: 1000.0, export_kwh: 2625.0, ..Default::default() };
        cash_flow(&tariff, &ec, &Plant { dc_kwp: 8.0, ac_kw: 6.0, battery_kwh: 5.0, pv_ac_kwh: 8000.0 }, without, with)
    }
    fn legacy_economics() -> Economics {
        use solarcraft_model::plant::Loan;
        Economics { horizon_years: 25, subsidy: 500.0, loan: Some(Loan { amount: 6000.0, rate_pct: 4.5, years: 12 }), inverter_replacement_cost: 900.0, ..Default::default() }
    }
    #[test]
    fn results_without_the_new_options_are_bit_identical_to_the_single_loan_model() {
        // Reference values produced by the model before taxes, loan lists and incentives existed.
        let r = legacy_case(legacy_economics());
        assert_eq!(r.npv, 5876.418915009063);
        assert_eq!(r.irr_pct, Some(9.153119133831177));
        assert_eq!(r.payback_years, Some(14.139732093447321));
        assert_eq!(r.lcoe_per_kwh, 0.13223224205584694);
        let row = |y: usize| { let y = &r.years[y]; (y.savings, y.export_revenue, y.om, y.replacements, y.loan, y.cash_flow, y.cumulative, y.energy_kwh) };
        assert_eq!(r.years[0].cash_flow, -6050.0);
        assert_eq!(row(1), (900.0, 210.0, 125.5, 0.0, 657.99713181896, 326.50286818103996, -5723.49713181896, 8000.0));
        assert_eq!(row(4), (971.6999912653248, 213.77722306683455, 133.181604, 0.0, 657.99713181896, 394.29847851319937, -4609.532060447681, 7904.3834879999995));
        assert_eq!(row(12), (1192.0780844972617, 224.18529836331825, 156.04347570352883, 1350.0, 657.99713181896, -747.777224661909, -1896.9747716217175, 7654.956192070391));
        assert_eq!(row(25), (1661.7283320159515, 242.19010064874476, 201.85887480914073, -1306.7307692307693, 0.0, 3008.7903270863253, 16478.993166797405, 7266.313130220692));
        assert_eq!(r.years[25].cumulative, 16478.993166797405);
        // Disabled taxes with every other tax field set change nothing, and no new keys are serialized.
        let off = Taxes { enabled: false, vat_pct: 19.0, income_tax_pct: 30.0, ..Default::default() };
        let other = legacy_case(Economics { tax: off, ..legacy_economics() });
        assert_eq!(serde_json::to_string(&other.years).unwrap().replace(',', ""), serde_json::to_string(&r.years).unwrap().replace(',', ""));
        assert_eq!(other.npv, r.npv);
        let json = serde_json::to_value(&r.years[3]).unwrap();
        for key in ["vat", "depreciation", "taxable_income", "tax", "pre_tax_cash_flow", "incentives"] { assert!(json.get(key).is_none(), "{key}"); }
        // The legacy loan equals the same loan entered in the list.
        let listed = legacy_case(Economics { loan: None, loans: vec![LoanTerms::from(&solarcraft_model::plant::Loan { amount: 6000.0, rate_pct: 4.5, years: 12 })], ..legacy_economics() });
        assert_eq!(listed.npv, r.npv);
    }
    fn simple(ec: Economics, tariff: Tariff) -> Finance {
        let without = Bill { energy: 400.0, total: 400.0, ..Default::default() };
        let with = Bill { export_credit: 100.0, export_kwh: 1000.0, ..Default::default() };
        let ec = Economics { horizon_years: 4, degradation_pct_per_year: 0.0, discount_rate_pct: 0.0, cost_fixed: 1000.0, cost_per_kwp: 0.0,
            cost_per_battery_kwh: 0.0, om_pct_of_investment: 0.0, inverter_replacement_year: 0, inverter_replacement_cost: 1.0,
            battery_replacement_year: 0, ..ec };
        cash_flow(&tariff, &ec, &Plant { dc_kwp: 1.0, ac_kw: 1.0, battery_kwh: 0.0, pv_ac_kwh: 1000.0 }, without, with)
    }
    fn flat() -> Tariff { Tariff { import_escalation_pct: 0.0, export_escalation_pct: 0.0, ..Default::default() } }

    #[test]
    fn vat_income_tax_and_depreciation_enter_the_cash_flow() {
        use solarcraft_model::economics::Depreciation;
        // Savings 400 + export 100 a year, investment 1000.
        let private = Taxes { enabled: true, vat_pct: 20.0, income_tax_pct: 30.0, depreciation: Depreciation::StraightLine { years: 4 }, ..Default::default() };
        let r = simple(Economics { tax: private.clone(), ..Default::default() }, flat());
        // VAT is a cost: 200 in year 0; the depreciable base is 1200 (300 a year).
        assert_eq!(r.years[0].vat, 200.0);
        assert_eq!(r.years[0].cash_flow, -1200.0);
        assert_eq!(r.years[1].depreciation, 300.0);
        assert_eq!(r.years[1].taxable_income, 200.0);
        assert_eq!(r.years[1].tax, 60.0);
        assert_eq!(r.years[1].pre_tax_cash_flow, 500.0);
        assert_eq!(r.years[1].cash_flow, 440.0);
        assert_eq!(r.npv, -1200.0 + 4.0 * 440.0);
        assert_eq!(r.npv_pre_tax, Some(-1200.0 + 4.0 * 500.0));
        // Business use: VAT is refunded and does not enter the base.
        let business = Taxes { vat_recoverable: true, ..private.clone() };
        let b = simple(Economics { tax: business, ..Default::default() }, flat());
        assert_eq!((b.years[0].vat, b.years[0].cash_flow, b.years[1].depreciation, b.years[1].tax), (0.0, -1000.0, 250.0, 75.0));
        // Gross prices with recoverable VAT: the entered 1000 contains 166.67 refundable VAT.
        let gross = Taxes { vat_recoverable: true, costs_include_vat: true, ..private };
        let g = simple(Economics { tax: gross, ..Default::default() }, flat());
        assert!((g.years[0].vat + 1000.0 * 0.2 / 1.2).abs() < 1e-9 && (g.years[0].cash_flow + 1000.0 + g.years[0].vat).abs() < 1e-9);
    }

    #[test]
    fn tax_losses_are_refunded_or_carried_forward() {
        use solarcraft_model::economics::Depreciation;
        // Depreciation of 1000 over 2 years offsets the income of years 1 and 2; years 3 and 4 are taxable.
        let base = Taxes { enabled: true, income_tax_pct: 50.0, depreciation: Depreciation::StraightLine { years: 2 }, ..Default::default() };
        let offset = simple(Economics { tax: base.clone(), ..Default::default() }, flat());
        assert_eq!(offset.years.iter().map(|y| y.tax).collect::<Vec<_>>(), [0.0, 0.0, 0.0, 250.0, 250.0]);
        let small = Economics { tax: Taxes { depreciation: Depreciation::StraightLine { years: 1 }, ..base.clone() }, ..Default::default() };
        // Year 1: 500 - 1000 = -500 → refund of 250 (offset); carried forward it is used in year 2 (500 - 500).
        let offset = simple(small.clone(), flat());
        assert_eq!((offset.years[1].taxable_income, offset.years[1].tax, offset.years[2].tax), (-500.0, -250.0, 250.0));
        let carried = simple(Economics { tax: Taxes { losses: solarcraft_model::economics::TaxLosses::CarryForward, ..small.tax }, ..small }, flat());
        assert_eq!((carried.years[1].tax, carried.years[2].tax, carried.years[3].tax), (0.0, 0.0, 250.0));
    }

    #[test]
    fn grants_bonuses_and_a_later_export_price_change_are_time_dependent() {
        use solarcraft_model::economics::{ExportPriceChange, Incentive};
        let ec = Economics { incentives: vec![
            Incentive::InvestmentGrant { name: "grant".into(), amount: 300.0, year: 0, taxable: false },
            Incentive::InvestmentGrant { name: "late".into(), amount: 50.0, year: 3, taxable: false },
            Incentive::ProductionBonus { name: "bonus".into(), price_per_kwh: 0.1, from_year: 2, to_year: 3, escalation_pct: 0.0 },
        ], ..Default::default() };
        let tariff = Tariff { export: ExportCompensation::Fixed { price: 0.1 },
            export_changes: vec![ExportPriceChange { after_year: 2, price: 0.04, escalation_pct: 10.0 }], ..flat() };
        let r = simple(ec, tariff);
        assert_eq!(r.years[0].cash_flow, -700.0);
        assert_eq!(r.years.iter().map(|y| y.incentives).collect::<Vec<_>>(), [300.0, 0.0, 100.0, 150.0, 0.0]);
        // 1000 kWh exported: 0.10 in years 1-2, then 0.04, growing 10 % a year.
        let revenue: Vec<f64> = r.years.iter().map(|y| (y.export_revenue * 1e9).round() / 1e9).collect();
        assert_eq!(revenue, [0.0, 100.0, 100.0, 40.0, 44.0]);
        assert_eq!(r.years[3].cash_flow, 400.0 + 40.0 + 150.0);
    }

    #[test]
    fn costs_and_dscr_match_an_independent_spreadsheet() {
        // ECO-006 and ECO-011: investment, subsidy, escalating and component O&M, inverter and battery
        // replacements with residual value, dated follow-up investments, an annuity loan with a grace
        // year, income tax with straight-line depreciation; every year, NPV, LCOE, DSCR, LLCR and PLCR
        // against a spreadsheet written independently from the documented definitions.
        use solarcraft_model::economics::{ComponentOm, Depreciation, FollowUpInvestment, Repayment};
        let fixture = include_str!("../tests/fixtures/cash_flow_costs_dscr.txt");
        let values = |key: &str| -> Vec<Vec<f64>> { fixture.lines().filter(|l| l.split(' ').next() == Some(key))
            .map(|l| l.split(' ').skip(1).map(|v| v.parse().unwrap()).collect()).collect() };
        let one = |key: &str| values(key)[0][0];
        let tariff = Tariff { import_escalation_pct: 3.0, export_escalation_pct: 0.0, ..Default::default() };
        let without = Bill { energy: 3000.0, fixed: 120.0, total: 3120.0, import_kwh: 10_000.0, ..Default::default() };
        let with = Bill { energy: 900.0, fixed: 120.0, export_credit: 600.0, total: 420.0, import_kwh: 3000.0, export_kwh: 7500.0, ..Default::default() };
        let ec = Economics { horizon_years: 12, discount_rate_pct: 5.0, cost_fixed: 2000.0, cost_per_kwp: 1000.0, cost_per_battery_kwh: 500.0,
            om_pct_of_investment: 1.5, om_escalation_pct: 2.0, inverter_replacement_year: 5, inverter_replacement_cost: 1500.0,
            battery_replacement_year: 7, battery_replacement_cost: 0.0, degradation_pct_per_year: 0.5, subsidy: 1000.0, loan: None,
            loans: vec![LoanTerms { name: "Bank".into(), repayment: Repayment::Annuity, amount: 10_000.0, investment_share_pct: None, rate_pct: 4.0,
                years: 8, grace_years: 1, payout_pct: 100.0, payments_per_year: 1 }],
            tax: Taxes { enabled: true, income_tax_pct: 25.0, depreciation: Depreciation::StraightLine { years: 10 }, ..Default::default() },
            follow_ups: vec![
                FollowUpInvestment { name: "Monitoring".into(), year: 4, amount: 800.0, escalation_pct: 2.5, life_years: Some(10) },
                FollowUpInvestment { name: "Fence".into(), year: 9, amount: 500.0, escalation_pct: 0.0, life_years: None }],
            component_om: ComponentOm { per_kwp: 10.0, per_battery_kwh: 5.0, fixed: 50.0, escalation_pct: 3.0 },
            ..Default::default() };
        let r = cash_flow(&tariff, &ec, &Plant { dc_kwp: 10.0, ac_kw: 8.0, battery_kwh: 8.0, pv_ac_kwh: 11_000.0 }, without, with);
        let close = |a: f64, b: f64, what: &str| assert!((a - b).abs() <= 1e-9 * b.abs().max(1.0), "{what}: {a} vs {b}");
        close(r.investment, one("investment"), "investment");
        close(r.years[0].cash_flow, one("year0"), "year 0");
        let rows = values("year");
        assert_eq!(rows.len(), 12);
        for row in rows {
            let y = &r.years[row[0] as usize];
            for (got, want, what) in [(y.savings, row[1], "savings"), (y.export_revenue, row[2], "export"), (y.om, row[3], "om"),
                (y.replacements, row[4], "replacements"), (y.follow_up, row[5], "follow-up"), (y.loan, row[6], "debt service"),
                (y.interest, row[7], "interest"), (y.principal, row[8], "principal"), (y.tax, row[9], "tax"), (y.cash_flow, row[10], "cash flow")] {
                close(got, want, &format!("year {} {what}", row[0]));
            }
        }
        close(r.npv, one("npv"), "npv");
        close(r.lcoe_per_kwh, one("lcoe"), "lcoe");
        let b = r.bankability.expect("bankability with a loan");
        let dscr = values("dscr");
        assert_eq!(b.dscr.len(), dscr.len());
        for (got, want) in b.dscr.iter().zip(&dscr) {
            assert_eq!(f64::from(got.year), want[0]);
            close(got.dscr, want[1], &format!("dscr {}", want[0]));
        }
        close(b.llcr, one("llcr"), "llcr");
        close(b.plcr, one("plcr"), "plcr");
    }

    #[test]
    fn a_tariff_phase_replaces_the_prices_from_its_start_year() {
        let without = Bill { energy: 250.0, total: 250.0, ..Default::default() };
        let phase_tariff = Tariff { import_escalation_pct: 10.0, ..flat() };
        let later = vec![PhaseBills { from_year: 3, tariff: phase_tariff, without, with: Bill::default(), consumers: vec![] }];
        let ec = Economics { horizon_years: 4, degradation_pct_per_year: 0.0, discount_rate_pct: 0.0, cost_fixed: 0.0, cost_per_kwp: 0.0, cost_per_battery_kwh: 0.0,
            om_pct_of_investment: 0.0, inverter_replacement_year: 0, inverter_replacement_cost: 1.0, battery_replacement_year: 0, ..Default::default() };
        let base = Bill { energy: 400.0, total: 400.0, ..Default::default() };
        let r = cash_flow_phased(&Tariff { import_escalation_pct: 5.0, ..flat() }, &ec, &Plant { dc_kwp: 1.0, ac_kw: 1.0, battery_kwh: 0.0, pv_ac_kwh: 1.0 },
            base, Bill::default(), vec![], later);
        let savings: Vec<f64> = r.years.iter().skip(1).map(|y| (y.savings * 1e9).round() / 1e9).collect();
        assert_eq!(savings, [400.0, 420.0, 250.0, 275.0]);
        assert_eq!(r.phases.len(), 1);
    }

    #[test]
    fn hourly_prices_replace_tariff_prices_and_negative_export_prices_cost_money() {
        use solarcraft_model::economics::SpotSeries;
        let mut t = Tariff { import_price: 1.0, export: ExportCompensation::Fixed { price: 0.5 }, ..Default::default() };
        let plain = bill(&t, &[1000.0, 1000.0], &[1000.0, 1000.0], &[0, 1]);
        assert_eq!((plain.energy, plain.export_credit), (2.0, 1.0));
        t.spot = Some(std::sync::Arc::new(SpotSeries { import: Some(vec![0.1, -0.05]), export: Some(vec![-0.2, 0.05]) }));
        let b = bill(&t, &[1000.0, 1000.0], &[1000.0, 1000.0], &[0, 1]);
        assert!((b.energy - 0.05).abs() < 1e-12);
        assert!((b.export_credit - (-0.15)).abs() < 1e-12);
        assert!((b.total - (0.05 + 0.15)).abs() < 1e-12);
        // Only an import series: the fixed export price still applies.
        t.spot = Some(std::sync::Arc::new(SpotSeries { import: Some(vec![0.1, 0.1]), export: None }));
        assert_eq!(bill(&t, &[0.0, 0.0], &[1000.0, 1000.0], &[0, 1]).export_credit, 1.0);
    }
    fn island(generator_replacement_year: u32, estimate: bool, reference_fuel: Option<f64>, system: solarcraft_model::workflow::SystemType) -> IslandFinance {
        use solarcraft_model::demand::IslandPlan;
        let mut p = solarcraft_model::Project::new("p", "Island", 4.0, -74.0);
        p.workflow.system = system;
        p.island_plan = Some(IslandPlan { minimum_generator_pct: 0.0, minimum_run_hours: 0, charge_battery: false, start_soc_pct: 0.0, stop_soc_pct: 0.0,
            fuel_price: 2.0, fuel_escalation_pct: 0.0, generator_investment: 1000.0, generator_replacement_year, generator_replacement_cost: 0.0,
            estimate_replacements: estimate, reference_fuel_per_kwh: reference_fuel, extras: None });
        p.economics = Economics { horizon_years: 10, discount_rate_pct: 0.0, cost_fixed: 0.0, cost_per_kwp: 0.0, cost_per_battery_kwh: 0.0,
            om_pct_of_investment: 0.0, ..Default::default() };
        let balance = crate::energy::Balance { generator_fuel: 100.0, generator_kwh: 400.0, load_kwh: 1000.0, load_served_kwh: 900.0, unserved_kwh: 100.0, ..Default::default() };
        island_cost(&p, 0.0, &balance, &[]).unwrap()
    }

    #[test]
    fn off_grid_cost_reports_lifetime_fuel_generator_replacement_and_a_diesel_reference() {
        use solarcraft_model::workflow::SystemType::{OffGridGenerator, OffGrid};
        let plain = island(0, false, None, OffGridGenerator);
        assert_eq!((plain.fuel_cost_total, plain.discounted_cost, plain.replacement_cost_discounted), (2000.0, 3000.0, 0.0));
        assert_eq!(plain.lcoe_per_kwh, plain.cost_per_served_kwh);
        assert!((plain.lcoe_per_kwh.unwrap() - 3000.0 / 9000.0).abs() < 1e-12);
        assert_eq!(plain.unserved_kwh_per_year, 100.0);
        // Diesel only: 0.25 fuel per kWh over 1000 kWh a year at price 2 → 500 a year, same generator.
        let reference = plain.diesel_reference.as_ref().unwrap();
        assert_eq!((reference.fuel_per_kwh, reference.fuel_cost_total, reference.discounted_cost), (0.25, 5000.0, 6000.0));
        assert!((reference.cost_per_kwh.unwrap() - 0.6).abs() < 1e-12);
        assert_eq!(reference.savings_discounted, 3000.0);
        // A generator replacement every 5 years falls in year 5 only (not at the end of the period).
        let replaced = island(5, false, None, OffGridGenerator);
        assert_eq!(replaced.years[4].replacements, 1000.0);
        assert_eq!(replaced.years.iter().filter(|y| y.replacements != 0.0).count(), 1);
        assert_eq!(replaced.replacement_cost_discounted, 1000.0);
        assert_eq!(replaced.diesel_reference.unwrap().discounted_cost, 7000.0);
        // With estimated replacements, replacements repeat and the remaining life of the last one is credited.
        let estimated = island(4, true, None, OffGridGenerator);
        assert_eq!(estimated.years[3].replacements, 1000.0);
        assert_eq!(estimated.years[7].replacements, 1000.0);
        assert_eq!(estimated.years[9].replacements, -500.0);
        // A PV-battery system has no generator to measure: the reference needs the specific fuel use.
        assert!(island(0, false, None, OffGrid).diesel_reference.is_none());
        let pv = island(0, false, Some(0.3), OffGrid);
        assert_eq!(pv.fuel_cost_total, 0.0);
        assert_eq!(pv.diesel_reference.unwrap().fuel_cost_total, 6000.0);
    }

    #[test]
    fn off_grid_cost_estimates_the_inverter_replacement_and_charges_each_generator_start() {
        use solarcraft_model::demand::{IslandExtras, IslandPlan};
        let run = |extras: Option<IslandExtras>, inverter_cost: f64| {
            let mut p = solarcraft_model::Project::new("p", "Island", 4.0, -74.0);
            p.workflow.system = solarcraft_model::workflow::SystemType::OffGridGenerator;
            p.island_plan = Some(IslandPlan { minimum_generator_pct: 0.0, minimum_run_hours: 0, charge_battery: false, start_soc_pct: 0.0, stop_soc_pct: 0.0,
                fuel_price: 2.0, fuel_escalation_pct: 0.0, generator_investment: 1000.0, generator_replacement_year: 0, generator_replacement_cost: 0.0,
                estimate_replacements: false, reference_fuel_per_kwh: None, extras });
            p.economics = Economics { horizon_years: 10, discount_rate_pct: 0.0, cost_fixed: 0.0, cost_per_kwp: 0.0, cost_per_battery_kwh: 0.0,
                om_pct_of_investment: 0.0, om_escalation_pct: 0.0, inverter_replacement_year: 6, inverter_replacement_cost: inverter_cost, ..Default::default() };
            let balance = crate::energy::Balance { generator_fuel: 100.0, generator_kwh: 400.0, load_kwh: 1000.0, load_served_kwh: 900.0, generator_starts: 50, ..Default::default() };
            (installed_inverter_kw(&p), island_cost(&p, 0.0, &balance, &[]).unwrap())
        };
        let (kw, plain) = run(None, 0.0);
        assert!(kw > 1.0 && plain.inverter_replacement_estimated.is_none() && plain.replacement_cost_discounted == 0.0);
        // Asking for the estimate prices the replacement at 120 per kW of inverter power in year 6.
        let (_, estimated) = run(Some(IslandExtras { estimate_inverter_replacement: true, ..Default::default() }), 0.0);
        assert!((estimated.inverter_replacement_estimated.unwrap() - 120.0 * kw).abs() < 1e-9);
        assert!((estimated.years[5].replacements - 120.0 * kw).abs() < 1e-9);
        // An entered cost always wins over the estimate.
        let (_, entered) = run(Some(IslandExtras { estimate_inverter_replacement: true, inverter_cost_per_kw: Some(300.0), ..Default::default() }), 777.0);
        assert!(entered.inverter_replacement_estimated.is_none() && entered.years[5].replacements == 777.0);
        // 50 starts a year at 4 each add 200 to the yearly maintenance line.
        let (_, started) = run(Some(IslandExtras { generator_start_cost: 4.0, ..Default::default() }), 0.0);
        assert!(started.years.iter().all(|y| (y.maintenance - 200.0).abs() < 1e-9));
        assert!((started.discounted_cost - plain.discounted_cost - 2000.0).abs() < 1e-9);
    }

    #[test]
    fn holidays_bill_as_sunday_in_time_of_use_periods_and_zone_schedules() {
        use solarcraft_model::holidays::{HolidayAs, HolidayCalendar, HolidayDate, HolidayRegion};
        use solarcraft_model::plant::{TouPeriod, ZoneSchedule};
        let peak = TouPeriod { name: "peak".into(), price: 0.5, start_hour: 18, end_hour: 22, weekdays: true, weekends: false, months: vec![] };
        let mut t = Tariff { import_price: 0.2, tou: vec![peak], ..Default::default() };
        let doy = |m, d| solarcraft_model::holidays::day_of_year(m, d).unwrap();
        let at = |m, d| doy(m, d) * 24 + 19;
        // 1 Jan (Wednesday) and Easter Monday 21 Apr 2025.
        assert_eq!((import_price(&t, at(1, 1)), import_price(&t, at(4, 21))), (0.5, 0.5));
        t.holidays = Some(HolidayCalendar { dates: vec![HolidayDate { month: 1, day: 1 }], ..Default::default() });
        assert_eq!((import_price(&t, at(1, 1)), import_price(&t, at(1, 2)), import_price(&t, at(4, 21))), (0.2, 0.5, 0.5));
        t.holidays = Some(HolidayCalendar { regions: vec![HolidayRegion::De], ..Default::default() });
        assert_eq!((import_price(&t, at(4, 21)), import_price(&t, at(4, 22)), import_price(&t, at(12, 25))), (0.2, 0.5, 0.2));
        // A holiday on a Sunday stays a Sunday; the season is the month set of a period.
        t.tou[0].months = vec![4];
        assert_eq!((import_price(&t, at(4, 22)), import_price(&t, at(5, 6))), (0.5, 0.2));
        // Zone schedule: Sunday row cheap (zone 1), weekday row dear (zone 2); holidays use the Sunday row, or the Saturday row.
        let day = |zone: u32| vec![zone; 288];
        let zones = ZoneSchedule { weekday_rows: [0, 1, 1, 1, 1, 1, 2], rows: vec![day(1), day(2), day(3)], zone_prices: vec![0.1, 0.4, 0.3], zone_names: vec![], time_plus_minutes: None, raw_encoded: String::new() };
        let mut z = Tariff { zones: Some(zones), ..Default::default() };
        assert_eq!(import_price(&z, at(12, 25)), 0.4);
        z.holidays = Some(HolidayCalendar { regions: vec![HolidayRegion::De], ..Default::default() });
        assert_eq!(import_price(&z, at(12, 25)), 0.1);
        z.holidays.as_mut().unwrap().treat_as = HolidayAs::Saturday;
        assert_eq!(import_price(&z, at(12, 25)), 0.3);
        // Without holidays nothing is serialized.
        assert!(serde_json::to_value(Tariff::default()).unwrap().get("holidays").is_none());
    }

    fn peaks_bill(t: &Tariff, peaks: &[(usize, f32)]) -> Bill {
        let mut import = vec![0.0f32; 8760];
        for &(h, kw) in peaks { import[h] = kw * 1000.0; }
        let hours: Vec<u32> = (0..8760).collect();
        bill(t, &import, &vec![0.0; 8760], &hours)
    }
    fn near(a: f64, b: f64) { assert!((a - b).abs() < 1e-9, "{a} vs {b}"); }

    #[test]
    fn capacity_prices_annual_peak_contract_overrun_and_ratchet_at_the_boundaries() {
        use solarcraft_model::plant::{CapacityTariff, DemandRatchet};
        // Monthly peaks: January 10 kW, February 4, March 6.
        let peaks = [(5, 10.0), (744 + 5, 4.0), (59 * 24 + 5, 6.0)];
        let base = Tariff { import_price: 0.0, demand_charge_per_kw_month: 1.0, ..Default::default() };
        let plain = peaks_bill(&base, &peaks);
        near(plain.demand, 20.0);
        assert_eq!(plain.capacity, 0.0);
        let with = |c: CapacityTariff| peaks_bill(&Tariff { capacity: Some(c), ..base.clone() }, &peaks);
        // Annual peak: the single highest hour of the year.
        let b = with(CapacityTariff { annual_peak_per_kw: 2.0, ..Default::default() });
        near(b.capacity, 20.0); near(b.total, 40.0);
        // Contracted 8 kW at 5 per kW and year; only January exceeds it by 2 kW (penalty 3).
        near(with(CapacityTariff { contracted_kw: 8.0, contracted_price_per_kw_year: 5.0, overrun_penalty_per_kw: 3.0, ..Default::default() }).capacity, 40.0 + 6.0);
        // A peak exactly at the contracted capacity is no overrun; just above it is.
        near(with(CapacityTariff { contracted_kw: 10.0, contracted_price_per_kw_year: 5.0, overrun_penalty_per_kw: 3.0, ..Default::default() }).capacity, 50.0);
        near(with(CapacityTariff { contracted_kw: 9.5, overrun_penalty_per_kw: 3.0, ..Default::default() }).capacity, 1.5);
        // No contract, no overrun, whatever the penalty.
        near(with(CapacityTariff { overrun_penalty_per_kw: 3.0, ..Default::default() }).capacity, 0.0);
        // Ratchet: 80 % of the highest of the 2 previous months.
        let ratchet = |pct, months| with(CapacityTariff { ratchet: Some(DemandRatchet { pct, months }), ..Default::default() });
        near(ratchet(80.0, 2).demand, 10.0 + 8.0 + 8.0 + 4.8 + 4.8);
        near(ratchet(80.0, 1).demand, 10.0 + 8.0 + 6.0 + 4.8);
        near(ratchet(0.0, 3).demand, 20.0);
        near(ratchet(100.0, 12).demand, 120.0);
        near(ratchet(100.0, 1).demand, 10.0 + 10.0 + 6.0 + 6.0);
        // The year repeats: a December peak raises January's billing demand.
        let dec = peaks_bill(&Tariff { capacity: Some(CapacityTariff { ratchet: Some(DemandRatchet { pct: 50.0, months: 1 }), ..Default::default() }), ..base.clone() }, &[(8759, 10.0)]);
        near(dec.demand, 10.0 + 5.0);
        // Capacity charges are part of the bill and of the cash-flow savings; the monthly bill without the new fields is unchanged.
        let json = serde_json::to_value(&plain).unwrap();
        assert!(json.get("capacity").is_none());
        assert!(serde_json::to_value(&b).unwrap().get("capacity").is_some());
        let no_pv = with(CapacityTariff { annual_peak_per_kw: 2.0, ..Default::default() });
        let pv = peaks_bill(&Tariff { capacity: Some(CapacityTariff { annual_peak_per_kw: 2.0, ..Default::default() }), ..base.clone() }, &[(5, 4.0), (744 + 5, 4.0), (59 * 24 + 5, 4.0)]);
        let econ = Economics { horizon_years: 1, ..Default::default() };
        let r = cash_flow(&Tariff { import_escalation_pct: 0.0, ..base }, &econ, &Plant { dc_kwp: 1.0, ac_kw: 1.0, battery_kwh: 0.0, pv_ac_kwh: 1.0 }, no_pv, pv);
        // Demand charge 20 → 12 and annual peak 20 → 8.
        near(r.years[1].savings, 8.0 + 12.0);
    }

    #[test]
    fn follow_up_investments_residual_value_and_component_om() {
        use solarcraft_model::economics::{ComponentOm, FollowUpInvestment};
        let ec = Economics { follow_ups: vec![FollowUpInvestment { name: "new roof layer".into(), year: 2, amount: 100.0, escalation_pct: 10.0, life_years: Some(8) },
            FollowUpInvestment { name: "monitoring".into(), year: 3, amount: 50.0, escalation_pct: 0.0, life_years: None }],
            component_om: ComponentOm { per_kwp: 10.0, per_battery_kwh: 0.0, fixed: 5.0, escalation_pct: 10.0 }, ..Default::default() };
        let r = simple(ec, flat());
        near(r.years[2].follow_up, 121.0);
        near(r.years[3].follow_up, 50.0);
        // Life 8 from year 2 ends in year 10; 6 of 8 years remain at the end of year 4.
        near(r.years[4].follow_up, -121.0 * 0.75);
        near(r.years[1].om, 15.0); near(r.years[2].om, 16.5);
        near(r.years[2].cash_flow, 400.0 + 100.0 - 16.5 - 121.0);
        // A payment in the last year with a life covering the horizon nets to zero.
        let last = simple(Economics { follow_ups: vec![FollowUpInvestment { name: "x".into(), year: 4, amount: 10.0, escalation_pct: 0.0, life_years: Some(5) }], ..Default::default() }, flat());
        near(last.years[4].follow_up, 0.0);
        let json = serde_json::to_value(&simple(Economics::default(), flat()).years[2]).unwrap();
        assert!(json.get("follow_up").is_none());
        assert!(serde_json::to_value(Economics::default()).unwrap().get("follow_ups").is_none());
        assert!(serde_json::to_value(Economics::default()).unwrap().get("component_om").is_none());
    }

    #[test]
    fn sculpted_repayment_holds_the_dscr_at_the_target_every_year() {
        use solarcraft_model::economics::Repayment;
        // CFADS 500 a year; debt service 500 / 1.25 = 400; sized debt = PV of 400 at 8 % over 4 years.
        let sculpted = LoanTerms { name: "bank".into(), repayment: Repayment::Sculpted { target_dscr: 1.25 }, amount: 0.0, investment_share_pct: None, rate_pct: 8.0, years: 4, grace_years: 0, payout_pct: 100.0, payments_per_year: 1 };
        assert!(sculpted.valid());
        let r = simple(Economics { loans: vec![sculpted.clone()], ..Default::default() }, flat());
        let b = r.bankability.as_ref().unwrap();
        assert!(b.dscr.iter().all(|d| (d.dscr - 1.25).abs() < 1e-9 && (d.debt_service - 400.0).abs() < 1e-9), "{:?}", b.dscr);
        let debt: f64 = (1..=4).map(|y| 400.0 / 1.08_f64.powi(y)).sum();
        near(b.debt, debt);
        // A tighter target gives less debt; the equity cash flow in year 0 pays the rest.
        let tight = simple(Economics { loans: vec![LoanTerms { repayment: Repayment::Sculpted { target_dscr: 2.0 }, ..sculpted.clone() }], ..Default::default() }, flat());
        assert!(tight.bankability.as_ref().unwrap().debt < debt);
        near(tight.years[0].cash_flow, -1000.0 + tight.bankability.as_ref().unwrap().debt);
        // Invalid targets are refused.
        assert!(!LoanTerms { repayment: Repayment::Sculpted { target_dscr: 0.0 }, ..sculpted.clone() }.valid());
        // The serialized form is a tagged object and the plain names keep working.
        assert_eq!(serde_json::to_value(sculpted.repayment).unwrap(), serde_json::json!({"sculpted": {"target_dscr": 1.25}}));
        assert_eq!(serde_json::from_value::<Repayment>(serde_json::json!("bullet")).unwrap(), Repayment::Bullet);
    }

    #[test]
    fn dscr_llcr_and_plcr_follow_the_debt_service() {
        // CFADS 500 a year (savings 400 + export 100); no loan means no bankability section.
        assert!(simple(Economics::default(), flat()).bankability.is_none());
        let amortizing = LoanTerms { name: "bank".into(), repayment: solarcraft_model::economics::Repayment::Annuity, amount: 800.0, investment_share_pct: None, rate_pct: 0.0, years: 4, grace_years: 0, payout_pct: 100.0, payments_per_year: 1 };
        let r = simple(Economics { loans: vec![amortizing.clone()], ..Default::default() }, flat());
        let b = r.bankability.as_ref().unwrap();
        assert_eq!(b.dscr.len(), 4);
        assert!(b.dscr.iter().all(|d| (d.cfads - 500.0).abs() < 1e-9 && (d.debt_service - 200.0).abs() < 1e-9 && (d.dscr - 2.5).abs() < 1e-12));
        near(b.min_dscr, 2.5); near(b.avg_dscr, 2.5); near(b.llcr, 2.5); near(b.plcr, 2.5);
        // Bullet at 10 %: 80 interest a year and the principal in year 4.
        let bullet = LoanTerms { repayment: solarcraft_model::economics::Repayment::Bullet, rate_pct: 10.0, ..amortizing };
        let r = simple(Economics { loans: vec![bullet], ..Default::default() }, flat());
        let b = r.bankability.unwrap();
        near(b.dscr[0].dscr, 6.25); near(b.dscr[3].dscr, 500.0 / 880.0);
        near(b.min_dscr, 500.0 / 880.0);
        near(b.avg_dscr, (3.0 * 6.25 + 500.0 / 880.0) / 4.0);
        let pv: f64 = (1..=4).map(|y| 500.0 / 1.1_f64.powi(y)).sum();
        near(b.llcr, pv / 800.0); near(b.plcr, pv / 800.0);
        assert_eq!(b.loan_life_years, 4);
    }

    #[test]
    fn irr_of_simple_annuity() {
        // −1000 then 10 × 150 → IRR ≈ 8.144 %.
        let mut cf = vec![-1000.0]; cf.extend(std::iter::repeat_n(150.0, 10));
        assert!((irr(&cf).unwrap() - 0.08144).abs() < 1e-4);
    }
    #[test]
    fn tou_and_net_metering() {
        use solarcraft_model::plant::TouPeriod;
        let mut t = Tariff { import_price: 0.2, export: ExportCompensation::NetMetering { surplus_price: 0.05 }, ..Default::default() };
        t.tou.push(TouPeriod { name: "peak".into(), price: 0.5, start_hour: 18, end_hour: 22, weekdays: true, weekends: false, months: vec![] });
        assert_eq!(import_price(&t, 19), 0.5); // 1 Jan (Wednesday) 19:00
        assert_eq!(import_price(&t, 4 * 24 + 19), 0.2); // Sunday
        let hours: Vec<u32> = (0..8760).collect();
        let imp = vec![100.0f32; 8760];
        let mut exp = vec![0.0f32; 8760]; exp[12] = 5000.0; // 5 kWh in January
        let b = bill(&t, &imp, &exp, &hours);
        assert!(b.export_credit > 5.0 * 0.2 - 1e-9 && b.export_credit < 5.0 * 0.5);
    }
}


#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IslandYear {
    pub year: u32,
    pub fuel_cost: f64,
    pub maintenance: f64,
    pub replacements: f64,
    pub discounted_cost: f64,
}

/// Supplying the same demand from a diesel generator alone.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DieselReference {
    /// Fuel per kWh of generator output (measured in the simulation unless given in the island plan).
    pub fuel_per_kwh: f64,
    pub investment: f64,
    pub years: Vec<IslandYear>,
    pub fuel_cost_total: f64,
    pub discounted_cost: f64,
    pub cost_per_kwh: Option<f64>,
    /// Discounted cost of the diesel-only supply minus that of the simulated system (positive: the system is cheaper).
    pub savings_discounted: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IslandFinance {
    pub currency: String,
    pub investment: f64,
    pub discounted_cost: f64,
    pub discounted_served_kwh: f64,
    pub cost_per_served_kwh: Option<f64>,
    pub years: Vec<IslandYear>,
    /// Levelized cost of electricity: discounted lifetime cost per discounted served kWh.
    #[serde(default)]
    pub lcoe_per_kwh: Option<f64>,
    /// Fuel over the analysis period, nominal and discounted.
    #[serde(default)]
    pub fuel_cost_total: f64,
    #[serde(default)]
    pub fuel_cost_discounted: f64,
    #[serde(default)]
    pub replacement_cost_discounted: f64,
    /// Requested demand that the system cannot serve in a simulated year.
    #[serde(default)]
    pub unserved_kwh_per_year: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub diesel_reference: Option<DieselReference>,
    /// Inverter replacement cost estimated from the installed inverter power (ECO-012), when the
    /// economics give none and the island plan asks for the estimate.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inverter_replacement_estimated: Option<f64>,
}

/// Installed inverter AC power of an island project, kW: the PV inverter units and the AC battery
/// inverters of every storage group and island.
fn installed_inverter_kw(p: &solarcraft_model::Project) -> f64 {
    use solarcraft_model::plant::Coupling;
    let pv: f64 = solarcraft_model::derive::electrical(p).inverters.iter().filter_map(|u| p.library.inverter(&u.inverter_id)).map(|i| i.pac_max_w).sum();
    let banks = p.storage_banks().chain(p.island_clusters.iter().map(|c| &c.storage));
    let battery: f64 = banks.map(|bank| match &bank.coupling {
        Coupling::AcCoupled { battery_inverter_id } => p.library.battery_inverter(battery_inverter_id).map_or(0.0, |b| b.p_ac_max_w * f64::from(bank.units.max(1))),
        _ => 0.0,
    }).sum();
    (pv + battery) / 1000.0
}

/// Repeated representative-year dispatch. Fuel and maintenance prices escalate,
/// while the physical demand served and fuel volume repeat each year.
pub fn island_cost(p: &solarcraft_model::Project, dc_kwp: f64, balance: &crate::energy::Balance, clusters: &[crate::islands::ClusterResult]) -> Option<IslandFinance> {
    use solarcraft_model::demand::IslandPlan;
    let ec = &p.economics;
    // Generator plans with their fuel volume, output and requested load; plans without a generator for the reference.
    struct Source<'a> { plan: &'a IslandPlan, fuel: f64, generator_kwh: f64, load_kwh: f64, generator: bool, starts: f64 }
    let (capacity, sources): (f64, Vec<Source>) = if clusters.is_empty() {
        let plan = p.island_plan.as_ref()?;
        let capacity = p.storage.as_ref().and_then(|s| p.library.battery(&s.battery_id)
            .map(|b| b.capacity_kwh * f64::from(s.units))).unwrap_or(0.0);
        let generator = p.workflow.system == solarcraft_model::workflow::SystemType::OffGridGenerator;
        (capacity, vec![Source { plan, fuel: balance.generator_fuel, generator_kwh: balance.generator_kwh, load_kwh: balance.load_kwh, generator, starts: f64::from(balance.generator_starts) }])
    } else {
        let capacity = clusters.iter().map(|c| c.storage_kwh).sum();
        let sources = p.island_clusters.iter().zip(clusters).filter_map(|(config, result)| {
            config.controls.as_ref().map(|plan| Source { plan, fuel: result.balance.generator_fuel, generator_kwh: result.balance.generator_kwh,
                load_kwh: result.balance.load_kwh, generator: result.fuel_unit.is_some(), starts: f64::from(result.balance.generator_starts) })
        }).collect();
        (capacity, sources)
    };
    let fuel: Vec<&Source> = sources.iter().filter(|s| s.generator).collect();
    let generator_investment: f64 = fuel.iter().map(|s| s.plan.generator_investment).sum();
    let investment = ec.cost_fixed + dc_kwp * ec.cost_per_kwp + capacity * ec.cost_per_battery_kwh + generator_investment;
    let estimate = sources.iter().any(|s| s.plan.estimate_replacements);
    let battery_replacement = if ec.battery_replacement_cost > 0.0 || !estimate { ec.battery_replacement_cost } else { 0.6 * ec.cost_per_battery_kwh * capacity };
    let generator_replacement: Vec<(u32, f64)> = fuel.iter().filter(|s| s.plan.generator_replacement_year > 0).map(|s| {
        (s.plan.generator_replacement_year, if s.plan.generator_replacement_cost > 0.0 { s.plan.generator_replacement_cost } else { s.plan.generator_investment })
    }).collect();
    // Estimated inverter replacement (ECO-012): only when asked for and the economics enter no cost.
    let inverter_cost_estimate = sources.iter().filter_map(|s| s.plan.extras.as_ref()).find(|e| e.estimate_inverter_replacement)
        .filter(|_| ec.inverter_replacement_cost <= 0.0)
        .map(|e| e.inverter_cost_per_kw.unwrap_or(120.0) * installed_inverter_kw(p));
    let inverter_cost = inverter_cost_estimate.unwrap_or(ec.inverter_replacement_cost);
    let start_cost_per_year: f64 = fuel.iter().map(|s| s.plan.extras.as_ref().map_or(0.0, |e| e.generator_start_cost) * s.starts).sum();
    let n = ec.horizon_years;
    let replacements_in = |year: u32| -> f64 {
        let mut total = if estimate {
            let periodic = |life: u32, cost: f64| -> f64 {
                if life == 0 { return 0.0; }
                let mut v = 0.0;
                if year.is_multiple_of(life) && year < n { v += cost; }
                if year == n && life < n { v -= cost * ((n - 1) / life * life + life).saturating_sub(n) as f64 / life as f64; }
                v
            };
            periodic(ec.inverter_replacement_year, inverter_cost) + periodic(ec.battery_replacement_year, battery_replacement)
        } else {
            (if year == ec.inverter_replacement_year { inverter_cost } else { 0.0 })
                + if year == ec.battery_replacement_year { battery_replacement } else { 0.0 }
        };
        for &(life, cost) in &generator_replacement {
            if year.is_multiple_of(life) && year < n { total += cost; }
            if estimate && year == n && life < n { total -= cost * ((n - 1) / life * life + life).saturating_sub(n) as f64 / life as f64; }
        }
        total
    };
    let discount_at = |year: u32| (1.0 + ec.discount_rate_pct / 100.0).powi(year as i32).max(1e-9);
    let mut cost = investment - ec.subsidy;
    let mut energy = 0.0;
    let (mut fuel_total, mut fuel_discounted, mut replacement_discounted) = (0.0, 0.0, 0.0);
    let mut years = vec![];
    for year in 1..=ec.horizon_years {
        let fuel_cost: f64 = fuel.iter().map(|s| s.plan.fuel_price * s.fuel * (1.0 + s.plan.fuel_escalation_pct / 100.0).powi(year as i32 - 1)).sum();
        let maintenance = investment * ec.om_pct_of_investment / 100.0 * (1.0 + ec.om_escalation_pct / 100.0).powi(year as i32 - 1)
            + start_cost_per_year * (1.0 + ec.om_escalation_pct / 100.0).powi(year as i32 - 1);
        let replacements = replacements_in(year);
        let discount = discount_at(year);
        let discounted_cost = (fuel_cost + maintenance + replacements) / discount;
        cost += discounted_cost;
        energy += balance.load_served_kwh / discount;
        fuel_total += fuel_cost; fuel_discounted += fuel_cost / discount; replacement_discounted += replacements / discount;
        years.push(IslandYear { year, fuel_cost, maintenance, replacements, discounted_cost });
    }
    let cost_per_served_kwh = (energy > 0.0).then(|| cost / energy);
    // Diesel-only reference: one generator supplies all requested demand at the specific fuel use of the run.
    let reference = (!sources.is_empty() && sources.iter().all(|s| s.generator || s.plan.reference_fuel_per_kwh.is_some())).then(|| {
        let fuel_per_kwh = |s: &Source| s.plan.reference_fuel_per_kwh.or_else(|| (s.generator_kwh > 0.0).then(|| s.fuel / s.generator_kwh));
        let rates: Vec<Option<f64>> = sources.iter().map(fuel_per_kwh).collect();
        rates.iter().all(Option::is_some).then(|| {
            let investment: f64 = sources.iter().map(|s| s.plan.generator_investment).sum();
            let total_load: f64 = sources.iter().map(|s| s.load_kwh).sum();
            let mut cost = investment;
            let (mut fuel_total, mut rows) = (0.0, vec![]);
            for year in 1..=ec.horizon_years {
                let fuel_cost: f64 = sources.iter().zip(&rates).map(|(s, rate)| s.plan.fuel_price * rate.unwrap_or(0.0) * s.load_kwh
                    * (1.0 + s.plan.fuel_escalation_pct / 100.0).powi(year as i32 - 1)).sum();
                let maintenance = investment * ec.om_pct_of_investment / 100.0 * (1.0 + ec.om_escalation_pct / 100.0).powi(year as i32 - 1);
                let replacements: f64 = sources.iter().filter(|s| s.plan.generator_replacement_year > 0).map(|s| {
                    let (life, c) = (s.plan.generator_replacement_year, if s.plan.generator_replacement_cost > 0.0 { s.plan.generator_replacement_cost } else { s.plan.generator_investment });
                    let mut v = 0.0;
                    if year.is_multiple_of(life) && year < n { v += c; }
                    if s.plan.estimate_replacements && year == n && life < n { v -= c * ((n - 1) / life * life + life).saturating_sub(n) as f64 / life as f64; }
                    v
                }).sum();
                let discounted_cost = (fuel_cost + maintenance + replacements) / discount_at(year);
                cost += discounted_cost; fuel_total += fuel_cost;
                rows.push(IslandYear { year, fuel_cost, maintenance, replacements, discounted_cost });
            }
            let demand: f64 = (1..=ec.horizon_years).map(|y| total_load / discount_at(y)).sum();
            let weighted = if total_load > 0.0 { sources.iter().zip(&rates).map(|(s, r)| s.load_kwh * r.unwrap_or(0.0)).sum::<f64>() / total_load } else { 0.0 };
            DieselReference { fuel_per_kwh: weighted, investment, years: rows, fuel_cost_total: fuel_total, discounted_cost: cost,
                cost_per_kwh: (demand > 0.0).then(|| cost / demand), savings_discounted: 0.0 }
        })
    }).flatten();
    Some(IslandFinance { currency: p.tariff.currency.clone(), investment, discounted_cost: cost,
        discounted_served_kwh: energy, cost_per_served_kwh, years, lcoe_per_kwh: cost_per_served_kwh, fuel_cost_total: fuel_total,
        fuel_cost_discounted: fuel_discounted, replacement_cost_discounted: replacement_discounted,
        unserved_kwh_per_year: balance.unserved_kwh,
        diesel_reference: reference.map(|mut r| { r.savings_discounted = r.discounted_cost - cost; r }), inverter_replacement_estimated: inverter_cost_estimate })
}
