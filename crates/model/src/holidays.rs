// SPDX-License-Identifier: GPL-3.0-or-later
//! Holiday calendar for time-of-use tariffs. The tariff calendar is a fixed
//! 365-day reference year (2025, 1 January is a Wednesday), so every rule is
//! evaluated for that year; nothing is downloaded. Holidays are billed like a
//! Sunday (or Saturday) in time-of-use periods and zone schedules.
use serde::{Deserialize, Serialize};

/// Year of the tariff reference calendar.
pub const REFERENCE_YEAR: i32 = 2025;
const CUM: [u32; 12] = [0, 31, 59, 90, 120, 151, 181, 212, 243, 273, 304, 334];
const DAYS: [u32; 12] = [31, 28, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct HolidayDate { pub month: u32, pub day: u32 }

/// Built-in national holiday rules (fixed dates, Easter-relative and nth-weekday rules).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum HolidayRegion {
    /// Germany, nationwide holidays.
    De,
    /// Spain, nationwide holidays.
    Es,
    /// United States federal holidays, observed on the nearest weekday when they fall on a weekend.
    Us,
    /// Brazil, national holidays including Carnival and Corpus Christi.
    Br,
    /// Mexico, statutory holidays (Monday rules applied).
    Mx,
    /// Colombia, national holidays with the Emiliani-law Monday transfers.
    Co,
}

/// Which weekday a holiday is billed as.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum HolidayAs {
    #[default]
    Sunday,
    Saturday,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct HolidayCalendar {
    /// Explicit dates (month 1-12, day 1-31) of the reference year.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub dates: Vec<HolidayDate>,
    /// Built-in rule sets added to the explicit dates.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub regions: Vec<HolidayRegion>,
    /// Billing weekday of a holiday (Sunday unless set).
    #[serde(default)]
    pub treat_as: HolidayAs,
}

/// Zero-based day of the reference year; `None` for an impossible date (29 February does not exist).
pub fn day_of_year(month: u32, day: u32) -> Option<u32> {
    let m = month.checked_sub(1)? as usize;
    (*DAYS.get(m)? >= day && day >= 1).then(|| CUM[m] + day - 1)
}

/// Weekday of a day of the reference year, 0 = Monday.
pub fn weekday(doy: u32) -> u32 { (doy + 2) % 7 }

/// Day of the year of Easter Sunday (Gregorian computus) in the reference year.
pub fn easter() -> u32 {
    let y = REFERENCE_YEAR;
    let (a, b, c) = (y % 19, y / 100, y % 100);
    let (d, e) = (b / 4, b % 4);
    let f = (b + 8) / 25;
    let g = (b - f + 1) / 3;
    let h = (19 * a + b - d - g + 15) % 30;
    let (i, k) = (c / 4, c % 4);
    let l = (32 + 2 * e + 2 * i - h - k) % 7;
    let m = (a + 11 * h + 22 * l) / 451;
    let month = ((h + l - 7 * m + 114) / 31) as u32;
    let day = ((h + l - 7 * m + 114) % 31 + 1) as u32;
    CUM[month as usize - 1] + day - 1
}

/// `n`-th (1-based) given weekday of a month.
fn nth(month: u32, wd: u32, n: u32) -> u32 {
    let first = CUM[month as usize - 1];
    let d = (first..first + 7).find(|&d| weekday(d) == wd).unwrap_or(first);
    d + 7 * (n - 1)
}

fn last(month: u32, wd: u32) -> u32 {
    let end = CUM[month as usize - 1] + DAYS[month as usize - 1] - 1;
    (end - 6..=end).rev().find(|&d| weekday(d) == wd).unwrap_or(end)
}

/// First Monday on or after a day (Colombian transfer rule).
fn next_monday(doy: u32) -> u32 { doy + (7 - weekday(doy)) % 7 }

fn fixed(month: u32, day: u32) -> u32 { CUM[month as usize - 1] + day - 1 }

impl HolidayRegion {
    fn visit(self, out: &mut dyn FnMut(u32)) {
        let e = easter();
        match self {
            HolidayRegion::De => for d in [fixed(1, 1), e - 2, e + 1, fixed(5, 1), e + 39, e + 50, fixed(10, 3), fixed(12, 25), fixed(12, 26)] { out(d) },
            HolidayRegion::Es => for d in [fixed(1, 1), fixed(1, 6), e - 2, fixed(5, 1), fixed(8, 15), fixed(10, 12), fixed(11, 1), fixed(12, 6), fixed(12, 8), fixed(12, 25)] { out(d) },
            HolidayRegion::Us => {
                // A Saturday holiday is observed on Friday, a Sunday holiday on Monday (fixed-date holidays only).
                let observed = |d: u32| match weekday(d) { 5 => d.saturating_sub(1), 6 => d + 1, _ => d };
                for d in [fixed(1, 1), fixed(6, 19), fixed(7, 4), fixed(11, 11), fixed(12, 25)] { out(observed(d)) }
                for d in [nth(1, 0, 3), nth(2, 0, 3), last(5, 0), nth(9, 0, 1), nth(10, 0, 2), nth(11, 3, 4)] { out(d) }
            }
            HolidayRegion::Br => for d in [fixed(1, 1), e - 48, e - 47, e - 2, fixed(4, 21), fixed(5, 1), e + 60, fixed(9, 7), fixed(10, 12), fixed(11, 2), fixed(11, 15), fixed(11, 20), fixed(12, 25)] { out(d) },
            HolidayRegion::Mx => for d in [fixed(1, 1), nth(2, 0, 1), nth(3, 0, 3), fixed(5, 1), fixed(9, 16), nth(11, 0, 3), fixed(12, 25)] { out(d) },
            HolidayRegion::Co => {
                for d in [fixed(1, 1), e - 3, e - 2, fixed(5, 1), fixed(7, 20), fixed(8, 7), fixed(12, 8), fixed(12, 25)] { out(d) }
                for d in [fixed(1, 6), fixed(3, 19), e + 39, e + 60, e + 68, fixed(6, 29), fixed(8, 15), fixed(10, 12), fixed(11, 1), fixed(11, 11)] { out(next_monday(d)) }
            }
        }
    }
}

impl HolidayCalendar {
    /// One flag per day of the reference year.
    pub fn flags(&self) -> [bool; 365] {
        let mut flags = [false; 365];
        let mut set = |d: u32| if let Some(slot) = flags.get_mut(d as usize) { *slot = true };
        for d in &self.dates { if let Some(doy) = day_of_year(d.month, d.day) { set(doy) } }
        for region in &self.regions { region.visit(&mut set) }
        flags
    }

    pub fn is_holiday(&self, doy: u32) -> bool { self.flags().get(doy as usize).copied().unwrap_or(false) }

    /// Weekday (0 = Monday) a given day is billed as: the holiday weekday on a holiday, else its own.
    pub fn billing_weekday(&self, flags: &[bool; 365], doy: u32) -> u32 {
        if flags.get(doy as usize).copied().unwrap_or(false) { match self.treat_as { HolidayAs::Sunday => 6, HolidayAs::Saturday => 5 } } else { weekday(doy) }
    }

    pub fn valid(&self) -> bool {
        self.dates.len() <= 366 && self.dates.iter().all(|d| day_of_year(d.month, d.day).is_some())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn days(region: HolidayRegion) -> Vec<u32> {
        let c = HolidayCalendar { regions: vec![region], ..Default::default() };
        c.flags().iter().enumerate().filter(|(_, &f)| f).map(|(d, _)| d as u32).collect()
    }
    fn md(m: u32, d: u32) -> u32 { day_of_year(m, d).unwrap() }

    #[test]
    fn easter_of_the_reference_year_is_20_april_and_rules_are_relative_to_it() {
        assert_eq!(easter(), md(4, 20));
        let de = days(HolidayRegion::De);
        // Good Friday 18 Apr, Easter Monday 21 Apr, Ascension 29 May, Whit Monday 9 Jun.
        for (m, d) in [(4, 18), (4, 21), (5, 29), (6, 9), (10, 3), (12, 26)] { assert!(de.contains(&md(m, d)), "{m}-{d}"); }
        assert!(!de.contains(&md(4, 20)) && de.len() == 9);
    }

    #[test]
    fn us_holidays_use_nth_weekday_and_observed_dates() {
        let us = days(HolidayRegion::Us);
        // MLK 20 Jan, Presidents 17 Feb, Memorial 26 May, Labor 1 Sep, Columbus 13 Oct, Thanksgiving 27 Nov.
        for (m, d) in [(1, 20), (2, 17), (5, 26), (9, 1), (10, 13), (11, 27)] { assert!(us.contains(&md(m, d)), "{m}-{d}"); }
        // 2025: Juneteenth Thursday, 4 July Friday, 25 Dec Thursday; 11 Nov Tuesday.
        for (m, d) in [(6, 19), (7, 4), (11, 11), (12, 25), (1, 1)] { assert!(us.contains(&md(m, d)), "{m}-{d}"); }
        assert_eq!(us.len(), 11);
        // A Saturday date moves to Friday: 4 July 2026 would; here checked through the rule on 11 Oct (Saturday): not a holiday.
        assert!(!us.contains(&md(10, 11)));
    }

    #[test]
    fn colombian_holidays_move_to_monday_and_br_mx_es_have_their_fixed_dates() {
        let co = days(HolidayRegion::Co);
        // 6 Jan (Monday) stays; 19 Mar (Wed) -> 24 Mar; Ascension 29 May -> 2 Jun; Corpus 19 Jun -> 23 Jun; Sacred Heart 27 Jun -> 30 Jun; 29 Jun (Sun) -> 30 Jun.
        for (m, d) in [(1, 6), (3, 24), (6, 2), (6, 23), (6, 30), (8, 18), (10, 13), (11, 3), (11, 17), (4, 17), (4, 18)] { assert!(co.contains(&md(m, d)), "{m}-{d}"); }
        assert!(!co.contains(&md(3, 19)));
        let br = days(HolidayRegion::Br);
        // Carnival Monday/Tuesday 3 and 4 March, Corpus Christi 19 June.
        for (m, d) in [(3, 3), (3, 4), (6, 19), (9, 7), (11, 20)] { assert!(br.contains(&md(m, d)), "{m}-{d}"); }
        let mx = days(HolidayRegion::Mx);
        for (m, d) in [(2, 3), (3, 17), (11, 17), (9, 16)] { assert!(mx.contains(&md(m, d)), "{m}-{d}"); }
        let es = days(HolidayRegion::Es);
        assert!(es.contains(&md(4, 18)) && es.contains(&md(1, 6)) && es.len() == 10);
    }

    #[test]
    fn explicit_dates_are_validated_and_billed_as_the_chosen_weekday() {
        let c = HolidayCalendar { dates: vec![HolidayDate { month: 3, day: 5 }], treat_as: HolidayAs::Saturday, ..Default::default() };
        let flags = c.flags();
        let doy = md(3, 5);
        assert!(c.is_holiday(doy) && !c.is_holiday(doy + 1));
        assert_eq!((c.billing_weekday(&flags, doy), c.billing_weekday(&flags, doy + 1)), (5, weekday(doy + 1)));
        assert!(c.valid());
        assert!(!HolidayCalendar { dates: vec![HolidayDate { month: 2, day: 29 }], ..Default::default() }.valid());
        assert!(!HolidayCalendar { dates: vec![HolidayDate { month: 13, day: 1 }], ..Default::default() }.valid());
        assert!(!HolidayCalendar { dates: vec![HolidayDate { month: 4, day: 0 }], ..Default::default() }.valid());
    }
}
