// SPDX-License-Identifier: GPL-3.0-or-later
//! Loan schedules: annuity, equal principal and bullet loans with grace years,
//! partial payout and 1, 2, 4 or 12 payments per year.
use solarcraft_model::economics::{LoanTerms, Repayment};

/// Yearly totals of one loan.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Flow { pub payment: f64, pub interest: f64, pub principal: f64 }

pub struct Schedule {
    /// Cash received at commissioning.
    pub payout: f64,
    /// Nominal principal withheld at payout, booked as interest in year 0.
    pub withheld: f64,
    /// Totals for years 1..=horizon.
    pub years: Vec<Flow>,
}

#[cfg(test)]
pub fn schedule(loan: &LoanTerms, gross_investment: f64, horizon: u32) -> Schedule {
    schedule_with_cfads(loan, gross_investment, horizon, &[])
}

/// As [`schedule`]; `cfads[y - 1]` is the year-`y` cash flow available for debt service that a
/// sculpted loan follows (missing years count as zero).
pub fn schedule_with_cfads(loan: &LoanTerms, gross_investment: f64, horizon: u32, cfads: &[f64]) -> Schedule {
    if let Repayment::Sculpted { target_dscr } = loan.repayment { return sculpted(loan, gross_investment, horizon, target_dscr, cfads); }
    let nominal = loan.investment_share_pct.map_or(loan.amount, |share| gross_investment * share / 100.0);
    let payout = if loan.payout_pct >= 100.0 { nominal } else { nominal * loan.payout_pct / 100.0 };
    let mut years = vec![Flow::default(); horizon as usize];
    let per_year = loan.payments_per_year.max(1);
    let periods = per_year * loan.years;
    let grace = if loan.repayment == Repayment::Bullet { 0 } else { per_year * loan.grace_years.min(loan.years) };
    let repaying = periods.saturating_sub(grace).max(1);
    let i = loan.rate_pct / 100.0 / f64::from(per_year);
    let annuity = if i.abs() < 1e-12 { nominal / f64::from(repaying) } else { nominal * i / (1.0 - (1.0 + i).powi(-(repaying as i32))) };
    let mut balance = nominal;
    for k in 1..=periods {
        let interest = balance * i;
        let (payment, principal) = match loan.repayment {
            Repayment::Bullet if k == periods => (interest + balance, balance),
            Repayment::Bullet => (interest, 0.0),
            Repayment::Sculpted { .. } => unreachable!("sculpted loans are scheduled separately"),
            _ if k <= grace => (interest, 0.0),
            Repayment::Annuity => (annuity, annuity - interest),
            Repayment::EqualPrincipal => { let part = nominal / f64::from(repaying); (interest + part, part) }
        };
        balance -= principal;
        if let Some(year) = years.get_mut(((k - 1) / per_year) as usize) {
            year.payment += payment; year.interest += interest; year.principal += principal;
        }
    }
    Schedule { payout, withheld: nominal - payout, years }
}

/// Debt service of a year = CFADS / target DSCR (annual payments, interest on the opening balance).
/// Interest not covered by the debt service is capitalised; the last year repays the balance.
fn sculpted(loan: &LoanTerms, gross_investment: f64, horizon: u32, target: f64, cfads: &[f64]) -> Schedule {
    let rate = loan.rate_pct / 100.0;
    let service = |year: u32| (cfads.get(year as usize - 1).copied().unwrap_or(0.0) / target).max(0.0);
    let mut nominal = loan.investment_share_pct.map_or(loan.amount, |share| gross_investment * share / 100.0);
    if nominal <= 0.0 {
        // The debt the sculpted service carries: present value of the debt service after the grace years.
        nominal = (loan.grace_years + 1..=loan.years).map(|y| service(y) / (1.0 + rate).powi(y as i32)).sum();
    }
    let payout = if loan.payout_pct >= 100.0 { nominal } else { nominal * loan.payout_pct / 100.0 };
    let mut years = vec![Flow::default(); horizon as usize];
    let mut balance = nominal;
    for y in 1..=loan.years {
        if balance <= 1e-9 { break; }
        let interest = balance * rate;
        let principal = if y <= loan.grace_years { 0.0 } else if y == loan.years { balance } else { (service(y) - interest).min(balance) };
        balance -= principal;
        if let Some(year) = years.get_mut(y as usize - 1) { *year = Flow { payment: interest + principal, interest, principal }; }
    }
    Schedule { payout, withheld: nominal - payout, years }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn loan(repayment: Repayment, years: u32, grace: u32) -> LoanTerms {
        LoanTerms { name: "l".into(), repayment, amount: 1000.0, investment_share_pct: None, rate_pct: 5.0, years, grace_years: grace, payout_pct: 100.0, payments_per_year: 1 }
    }

    #[test]
    fn annuity_pays_the_standard_constant_installment() {
        let s = schedule(&loan(Repayment::Annuity, 10, 0), 0.0, 12);
        let a = 1000.0 * 0.05 / (1.0 - 1.05_f64.powi(-10));
        assert!(s.years[..10].iter().all(|y| y.payment == a));
        assert_eq!(s.years[10].payment, 0.0);
        assert!((s.years.iter().map(|y| y.principal).sum::<f64>() - 1000.0).abs() < 1e-9);
        assert!((s.years[0].interest - 50.0).abs() < 1e-12);
    }

    #[test]
    fn equal_principal_with_grace_pays_interest_only_first() {
        let s = schedule(&loan(Repayment::EqualPrincipal, 5, 2), 0.0, 5);
        assert_eq!((s.years[0].principal, s.years[1].principal), (0.0, 0.0));
        assert!((s.years[0].payment - 50.0).abs() < 1e-12);
        // 1000 / 3 per year from year 3; interest on the falling balance.
        assert!((s.years[2].principal - 1000.0 / 3.0).abs() < 1e-9);
        assert!((s.years[3].interest - (1000.0 - 1000.0 / 3.0) * 0.05).abs() < 1e-9);
        assert!((s.years.iter().map(|y| y.principal).sum::<f64>() - 1000.0).abs() < 1e-9);
    }

    #[test]
    fn bullet_repays_everything_in_the_last_year() {
        let s = schedule(&loan(Repayment::Bullet, 4, 0), 0.0, 6);
        assert!(s.years[..3].iter().all(|y| y.payment == 50.0 && y.principal == 0.0));
        assert!((s.years[3].payment - 1050.0).abs() < 1e-12);
        assert_eq!(s.years[4], Flow::default());
    }

    #[test]
    fn monthly_payments_accrue_less_interest_and_partial_payout_withholds() {
        let mut l = loan(Repayment::Annuity, 1, 0);
        l.payments_per_year = 12; l.payout_pct = 90.0;
        let s = schedule(&l, 0.0, 1);
        assert!((s.payout - 900.0).abs() < 1e-12 && (s.withheld - 100.0).abs() < 1e-12);
        assert!((s.years[0].principal - 1000.0).abs() < 1e-9);
        assert!(s.years[0].interest < 50.0 && s.years[0].interest > 26.0);
        let share = LoanTerms { investment_share_pct: Some(50.0), ..loan(Repayment::Bullet, 2, 0) };
        assert!((schedule(&share, 4000.0, 2).payout - 2000.0).abs() < 1e-12);
    }

    #[test]
    fn sculpted_debt_service_follows_cfads_over_the_target_dscr() {
        let cfads = [100.0, 120.0, 90.0, 110.0];
        let mut l = loan(Repayment::Sculpted { target_dscr: 1.25 }, 4, 0);
        l.amount = 0.0; l.rate_pct = 6.0;
        let s = schedule_with_cfads(&l, 0.0, 6, &cfads);
        // Sized to the debt the service carries, so the balance is exactly repaid by the last year.
        for (y, c) in cfads.iter().enumerate() { assert!((s.years[y].payment - c / 1.25).abs() < 1e-9, "year {}", y + 1); }
        assert!((s.years.iter().map(|y| y.principal).sum::<f64>() - s.payout).abs() < 1e-9);
        assert!((s.payout - cfads.iter().enumerate().map(|(y, c)| c / 1.25 / 1.06_f64.powi(y as i32 + 1)).sum::<f64>()).abs() < 1e-9);
        assert_eq!(s.years[4], Flow::default());
        // A fixed, smaller amount is repaid early; a larger one leaves a final-year balloon.
        l.amount = 100.0;
        let small = schedule_with_cfads(&l, 0.0, 6, &cfads);
        assert!((small.years.iter().map(|y| y.principal).sum::<f64>() - 100.0).abs() < 1e-9);
        assert!(small.years[3].payment < cfads[3] / 1.25);
        l.amount = 1000.0;
        let big = schedule_with_cfads(&l, 0.0, 6, &cfads);
        assert!((big.years.iter().map(|y| y.principal).sum::<f64>() - 1000.0).abs() < 1e-6);
        assert!(big.years[3].payment > cfads[3]);
    }
}
