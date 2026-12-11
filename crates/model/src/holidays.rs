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

/// Built-in holiday rules (fixed dates, Easter-relative and nth-weekday rules).
///
/// `de` and `es` are the nationwide holidays. A regional code (`de-by`, `es-ct`, ISO 3166-2
/// subdivision in lower case) is the nationwide set plus the region's own statutory holidays that
/// follow a fixed or Easter-relative rule. Rules that depend on the year's decree (for example
/// Spanish Santiago on 25 July, which regions move or drop yearly) or on the municipality
/// (Augsburg Peace Festival, Corpus Christi in parts of Saxony and Thuringia, Assumption in parts
/// of Bavaria) are not included. Whit Sunday and Easter Sunday (statutory in Brandenburg) are
/// Sundays already.
///
/// Germany (added to the nationwide set): Epiphany 6 Jan in BW, BY, ST; International Women's Day
/// 8 Mar in BE and MV; Corpus Christi (Easter + 60) in BW, BY, HE, NW, RP, SL; Assumption 15 Aug in
/// SL; World Children's Day 20 Sep in TH; Reformation Day 31 Oct in BB, HB, HH, MV, NI, SN, SH, ST,
/// TH; All Saints 1 Nov in BW, BY, NW, RP, SL; Day of Repentance and Prayer (the Wednesday before
/// 23 Nov) in SN.
///
/// Spain (added to the nationwide set; Holy Thursday is Easter - 3, Easter Monday Easter + 1):
/// AN 28 Feb and Holy Thursday; AR 23 Apr and Holy Thursday; AS 8 Sep and Holy Thursday; CB 28 Jul,
/// 15 Sep and Holy Thursday; CL 23 Apr and Holy Thursday; CM 31 May, Corpus Christi (Easter + 60) and
/// Holy Thursday; CN 30 May and Holy Thursday; CT Easter Monday, 24 Jun, 11 Sep and 26 Dec; EX
/// 8 Sep and Holy Thursday; GA Holy Thursday; IB 1 Mar, Holy Thursday and Easter Monday; MC 19 Mar,
/// 9 Jun and Holy Thursday; MD 2 May and Holy Thursday; NC 3 Dec, Holy Thursday and Easter Monday;
/// PV Holy Thursday and Easter Monday; RI 9 Jun and Holy Thursday; VC 19 Mar, Easter Monday,
/// 24 Jun and 9 Oct.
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
    /// Austria, national public holidays.
    At,
    /// France, national public holidays (without the Alsace-Moselle extras).
    Fr,
    /// Italy, national public holidays (without patron saints' days).
    It,
    /// Portugal, national public holidays (without Carnival and municipal holidays).
    Pt,
    /// Netherlands, national public holidays (King's Day moves to 26 April when 27 April is a Sunday; Liberation Day is not included).
    Nl,
    /// Belgium, national public holidays.
    Be,
    /// United Kingdom, England and Wales bank holidays with weekend substitution.
    Gb,
    /// Germany: nationwide holidays plus those of the state BW.
    #[serde(rename = "de-bw")]
    DeBw,
    /// Germany: nationwide holidays plus those of the state BY.
    #[serde(rename = "de-by")]
    DeBy,
    /// Germany: nationwide holidays plus those of the state BE.
    #[serde(rename = "de-be")]
    DeBe,
    /// Germany: nationwide holidays plus those of the state BB.
    #[serde(rename = "de-bb")]
    DeBb,
    /// Germany: nationwide holidays plus those of the state HB.
    #[serde(rename = "de-hb")]
    DeHb,
    /// Germany: nationwide holidays plus those of the state HH.
    #[serde(rename = "de-hh")]
    DeHh,
    /// Germany: nationwide holidays plus those of the state HE.
    #[serde(rename = "de-he")]
    DeHe,
    /// Germany: nationwide holidays plus those of the state MV.
    #[serde(rename = "de-mv")]
    DeMv,
    /// Germany: nationwide holidays plus those of the state NI.
    #[serde(rename = "de-ni")]
    DeNi,
    /// Germany: nationwide holidays plus those of the state NW.
    #[serde(rename = "de-nw")]
    DeNw,
    /// Germany: nationwide holidays plus those of the state RP.
    #[serde(rename = "de-rp")]
    DeRp,
    /// Germany: nationwide holidays plus those of the state SL.
    #[serde(rename = "de-sl")]
    DeSl,
    /// Germany: nationwide holidays plus those of the state SN.
    #[serde(rename = "de-sn")]
    DeSn,
    /// Germany: nationwide holidays plus those of the state ST.
    #[serde(rename = "de-st")]
    DeSt,
    /// Germany: nationwide holidays plus those of the state SH.
    #[serde(rename = "de-sh")]
    DeSh,
    /// Germany: nationwide holidays plus those of the state TH.
    #[serde(rename = "de-th")]
    DeTh,
    /// Spain: nationwide holidays plus those of the autonomous community AN.
    #[serde(rename = "es-an")]
    EsAn,
    /// Spain: nationwide holidays plus those of the autonomous community AR.
    #[serde(rename = "es-ar")]
    EsAr,
    /// Spain: nationwide holidays plus those of the autonomous community AS.
    #[serde(rename = "es-as")]
    EsAs,
    /// Spain: nationwide holidays plus those of the autonomous community CB.
    #[serde(rename = "es-cb")]
    EsCb,
    /// Spain: nationwide holidays plus those of the autonomous community CL.
    #[serde(rename = "es-cl")]
    EsCl,
    /// Spain: nationwide holidays plus those of the autonomous community CM.
    #[serde(rename = "es-cm")]
    EsCm,
    /// Spain: nationwide holidays plus those of the autonomous community CN.
    #[serde(rename = "es-cn")]
    EsCn,
    /// Spain: nationwide holidays plus those of the autonomous community CT.
    #[serde(rename = "es-ct")]
    EsCt,
    /// Spain: nationwide holidays plus those of the autonomous community EX.
    #[serde(rename = "es-ex")]
    EsEx,
    /// Spain: nationwide holidays plus those of the autonomous community GA.
    #[serde(rename = "es-ga")]
    EsGa,
    /// Spain: nationwide holidays plus those of the autonomous community IB.
    #[serde(rename = "es-ib")]
    EsIb,
    /// Spain: nationwide holidays plus those of the autonomous community MC.
    #[serde(rename = "es-mc")]
    EsMc,
    /// Spain: nationwide holidays plus those of the autonomous community MD.
    #[serde(rename = "es-md")]
    EsMd,
    /// Spain: nationwide holidays plus those of the autonomous community NC.
    #[serde(rename = "es-nc")]
    EsNc,
    /// Spain: nationwide holidays plus those of the autonomous community PV.
    #[serde(rename = "es-pv")]
    EsPv,
    /// Spain: nationwide holidays plus those of the autonomous community RI.
    #[serde(rename = "es-ri")]
    EsRi,
    /// Spain: nationwide holidays plus those of the autonomous community VC.
    #[serde(rename = "es-vc")]
    EsVc,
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

/// Regional extras of a German state (uppercase ISO code without `DE-`).
fn de_extras(code: &str, e: u32, out: &mut dyn FnMut(u32)) {
    let has = |list: &[&str]| list.contains(&code);
    if has(&["BW", "BY", "ST"]) { out(fixed(1, 6)); }
    if has(&["BE", "MV"]) { out(fixed(3, 8)); }
    if has(&["BW", "BY", "HE", "NW", "RP", "SL"]) { out(e + 60); }
    if has(&["SL"]) { out(fixed(8, 15)); }
    if has(&["TH"]) { out(fixed(9, 20)); }
    if has(&["BB", "HB", "HH", "MV", "NI", "SN", "SH", "ST", "TH"]) { out(fixed(10, 31)); }
    if has(&["BW", "BY", "NW", "RP", "SL"]) { out(fixed(11, 1)); }
    if has(&["SN"]) { if let Some(d) = (fixed(11, 16)..=fixed(11, 22)).find(|&d| weekday(d) == 2) { out(d); } }
}

/// Regional extras of a Spanish autonomous community (uppercase ISO code without `ES-`).
fn es_extras(code: &str, e: u32, out: &mut dyn FnMut(u32)) {
    let holy_thursday = !matches!(code, "CT" | "VC");
    if holy_thursday { out(e - 3); }
    let easter_monday = matches!(code, "CT" | "IB" | "NC" | "PV" | "VC");
    if easter_monday { out(e + 1); }
    let fixed_days: &[(u32, u32)] = match code {
        "AN" => &[(2, 28)], "AR" | "CL" => &[(4, 23)], "AS" | "EX" => &[(9, 8)], "CB" => &[(7, 28), (9, 15)], "CM" => &[(5, 31)], "CN" => &[(5, 30)],
        "CT" => &[(6, 24), (9, 11), (12, 26)], "GA" => &[(5, 17), (7, 25)], "IB" => &[(3, 1)], "MC" => &[(3, 19), (6, 9)], "MD" => &[(5, 2)], "NC" => &[(12, 3)], "RI" => &[(6, 9)],
        "VC" => &[(3, 19), (6, 24), (10, 9)], _ => &[],
    };
    for &(m, d) in fixed_days { out(fixed(m, d)); }
    if code == "CM" { out(e + 60); }
}

impl HolidayRegion {
    /// The ISO subdivision code of a regional variant (`BY`, `CT`) and its country.
    fn regional(self) -> Option<(&'static str, String)> {
        let name = serde_json::to_value(self).ok()?.as_str()?.to_string();
        let (country, code) = name.split_once('-')?;
        Some((if country == "de" { "de" } else { "es" }, code.to_uppercase()))
    }

    fn visit(self, out: &mut dyn FnMut(u32)) {
        let e = easter();
        if let Some((country, code)) = self.regional() {
            if country == "de" { HolidayRegion::De.visit(out); de_extras(&code, e, out); } else { HolidayRegion::Es.visit(out); es_extras(&code, e, out); }
            return;
        }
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
            HolidayRegion::At => for d in [fixed(1, 1), fixed(1, 6), e + 1, fixed(5, 1), e + 39, e + 50, e + 60, fixed(8, 15), fixed(10, 26), fixed(11, 1), fixed(12, 8), fixed(12, 25), fixed(12, 26)] { out(d) },
            HolidayRegion::Fr => for d in [fixed(1, 1), e + 1, fixed(5, 1), fixed(5, 8), e + 39, e + 50, fixed(7, 14), fixed(8, 15), fixed(11, 1), fixed(11, 11), fixed(12, 25)] { out(d) },
            HolidayRegion::It => for d in [fixed(1, 1), fixed(1, 6), e + 1, fixed(4, 25), fixed(5, 1), fixed(6, 2), fixed(8, 15), fixed(11, 1), fixed(12, 8), fixed(12, 25), fixed(12, 26)] { out(d) },
            HolidayRegion::Pt => for d in [fixed(1, 1), e - 2, fixed(4, 25), fixed(5, 1), e + 60, fixed(6, 10), fixed(8, 15), fixed(10, 5), fixed(11, 1), fixed(12, 1), fixed(12, 8), fixed(12, 25)] { out(d) },
            HolidayRegion::Nl => {
                let kings_day = if weekday(fixed(4, 27)) == 6 { fixed(4, 26) } else { fixed(4, 27) };
                for d in [fixed(1, 1), e + 1, kings_day, e + 39, e + 50, fixed(12, 25), fixed(12, 26)] { out(d) }
            }
            HolidayRegion::Be => for d in [fixed(1, 1), e + 1, fixed(5, 1), e + 39, e + 50, fixed(7, 21), fixed(8, 15), fixed(11, 1), fixed(11, 11), fixed(12, 25)] { out(d) },
            HolidayRegion::Gb => {
                // New Year on a weekend moves to the next Monday; Christmas and Boxing Day move to the next free weekdays.
                let new_year = fixed(1, 1);
                out(match weekday(new_year) { 5 => new_year + 2, 6 => new_year + 1, _ => new_year });
                for d in [e - 2, e + 1, nth(5, 0, 1), last(5, 0), last(8, 0)] { out(d) }
                let (christmas, boxing) = (fixed(12, 25), fixed(12, 26));
                let (c, b) = match weekday(christmas) { 5 => (christmas + 2, boxing + 2), 6 => (christmas + 2, boxing), 4 => (christmas, boxing + 2), _ => (christmas, boxing) };
                out(c); out(b);
            }
            _ => {} // regional variants are handled above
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
    fn european_national_sets_match_the_2025_calendar() {
        let check = |region: HolidayRegion, dates: &[(u32, u32)]| {
            let got = days(region);
            let want: Vec<u32> = { let mut v: Vec<u32> = dates.iter().map(|&(m, d)| md(m, d)).collect(); v.sort_unstable(); v };
            assert_eq!(got, want, "{region:?}");
        };
        // Easter 20 Apr 2025: Good Friday 18 Apr, Easter Monday 21 Apr, Ascension 29 May, Whit Monday 9 Jun, Corpus Christi 19 Jun.
        check(HolidayRegion::At, &[(1, 1), (1, 6), (4, 21), (5, 1), (5, 29), (6, 9), (6, 19), (8, 15), (10, 26), (11, 1), (12, 8), (12, 25), (12, 26)]);
        check(HolidayRegion::Fr, &[(1, 1), (4, 21), (5, 1), (5, 8), (5, 29), (6, 9), (7, 14), (8, 15), (11, 1), (11, 11), (12, 25)]);
        check(HolidayRegion::It, &[(1, 1), (1, 6), (4, 21), (4, 25), (5, 1), (6, 2), (8, 15), (11, 1), (12, 8), (12, 25), (12, 26)]);
        check(HolidayRegion::Pt, &[(1, 1), (4, 18), (4, 25), (5, 1), (6, 10), (6, 19), (8, 15), (10, 5), (11, 1), (12, 1), (12, 8), (12, 25)]);
        // 27 April 2025 is a Sunday: King's Day on Saturday 26 April.
        check(HolidayRegion::Nl, &[(1, 1), (4, 21), (4, 26), (5, 29), (6, 9), (12, 25), (12, 26)]);
        check(HolidayRegion::Be, &[(1, 1), (4, 21), (5, 1), (5, 29), (6, 9), (7, 21), (8, 15), (11, 1), (11, 11), (12, 25)]);
        // England and Wales 2025: early May 5 May, spring 26 May, summer 25 Aug.
        check(HolidayRegion::Gb, &[(1, 1), (4, 18), (4, 21), (5, 5), (5, 26), (8, 25), (12, 25), (12, 26)]);
        assert_eq!(serde_json::to_value(HolidayRegion::Gb).unwrap(), "gb");
    }

    #[test]
    fn german_states_and_spanish_communities_add_their_rules_to_the_national_set() {
        let de = days(HolidayRegion::De);
        let by = days(HolidayRegion::DeBy);
        // 2025: Epiphany Monday 6 Jan, Corpus Christi Thursday 19 Jun, All Saints Saturday 1 Nov.
        for (m, d) in [(1, 6), (6, 19), (11, 1)] { assert!(by.contains(&md(m, d)), "{m}-{d}"); }
        assert!(de.iter().all(|x| by.contains(x)) && by.len() == de.len() + 3);
        // Berlin: 8 March; Saxony: Reformation 31 Oct and Repentance Wednesday 19 Nov; Thuringia: 20 Sep.
        assert!(days(HolidayRegion::DeBe).contains(&md(3, 8)));
        let sn = days(HolidayRegion::DeSn);
        assert!(sn.contains(&md(10, 31)) && sn.contains(&md(11, 19)) && weekday(md(11, 19)) == 2 && sn.len() == de.len() + 2);
        assert!(days(HolidayRegion::DeTh).contains(&md(9, 20)));
        assert_eq!(days(HolidayRegion::DeNi).len(), de.len() + 1, "Lower Saxony adds only Reformation Day");
        // Spain: Catalonia has Easter Monday, 24 Jun, 11 Sep, 26 Dec and no Holy Thursday; Madrid has 2 May and Holy Thursday.
        let es = days(HolidayRegion::Es);
        let ct = days(HolidayRegion::EsCt);
        for (m, d) in [(4, 21), (6, 24), (9, 11), (12, 26)] { assert!(ct.contains(&md(m, d)), "{m}-{d}"); }
        assert!(!ct.contains(&md(4, 17)) && ct.len() == es.len() + 4);
        let md_ = days(HolidayRegion::EsMd);
        assert!(md_.contains(&md(5, 2)) && md_.contains(&md(4, 17)) && md_.len() == es.len() + 2);
        // Codes round-trip through the project file.
        let c: HolidayCalendar = serde_json::from_str(r#"{"regions": ["de-by", "es-ct"]}"#).unwrap();
        assert_eq!(c.regions, vec![HolidayRegion::DeBy, HolidayRegion::EsCt]);
        assert_eq!(serde_json::to_value(&c).unwrap()["regions"][1], "es-ct");
        // The national codes are unchanged.
        assert_eq!(serde_json::to_value(HolidayRegion::De).unwrap(), "de");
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
