// SPDX-License-Identifier: GPL-3.0-or-later
//! Local-time calendar for consumption profiles and tariffs.
//!
//! Weather years (TMY) mix months from different years, so the calendar is a
//! fixed 365-day reference year in local standard time (no daylight saving):
//! 1 January is a Wednesday (as in 2025) and 29 February does not exist. Each
//! weather hour is mapped by its UTC month/day/hour plus the site's UTC
//! offset, which keeps the mapping correct for mixed-year TMY files.
use solarcraft_model::climate::DstRule;
use solarcraft_pv::civil_from_days;

const CUM: [u32; 12] = [0, 31, 59, 90, 120, 151, 181, 212, 243, 273, 304, 334];

/// Hour of the reference year in local standard time (0..8759) for a weather hour midpoint.
pub fn local_hour_of_year(unix_mid: i64, utc_offset_h: f64) -> u32 {
    local_interval_hour(unix_mid - 1800, utc_offset_h)
}

pub fn local_interval_hour(unix_start: i64, utc_offset_h: f64) -> u32 {
    let (_, month, day) = civil_from_days(unix_start.div_euclid(86400));
    let day = day.min(if month == 2 { 28 } else { 31 });
    let day_index = i64::from(CUM[month as usize - 1] + day - 1);
    let local_seconds = day_index * 86400 + unix_start.rem_euclid(86400)
        + (utc_offset_h * 3600.0).round() as i64;
    local_seconds.div_euclid(3600).rem_euclid(8760) as u32
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LocalTime { pub month: u32, pub day_of_year: u32, pub hour: u32, /// 0 = Monday
    pub weekday: u32 }

pub fn local_time(hoy: u32) -> LocalTime {
    let doy = hoy / 24;
    let month = (0..12).rev().find(|&i| CUM[i] <= doy).unwrap_or(0) as u32 + 1;
    // 1 January of the reference year is a Wednesday (weekday 2).
    LocalTime { month, day_of_year: doy, hour: hoy % 24, weekday: (doy + 2) % 7 }
}

/// First day (0-based day of the reference year) on or after `from` that is a Sunday.
fn sunday_on_or_after(from: u32) -> u32 { (from..from + 7).find(|d| (d + 2) % 7 == 6).unwrap_or(from) }

/// Last Sunday on or before `to`.
fn sunday_on_or_before(to: u32) -> u32 { (to - 6..=to).rev().find(|d| (d + 2) % 7 == 6).unwrap_or(to) }

/// Daylight-saving period as standard-time hours of the reference year
/// (`start <= hour < end`), or `None` without a rule. The simulation always runs
/// in standard time; the rule only maps civil-time schedules onto it.
/// EU: 01:00 UTC on the last Sunday of March and October. US: 02:00 civil time on
/// the second Sunday of March (02:00 standard) and the first Sunday of November
/// (02:00 daylight = 01:00 standard). Fractional UTC offsets are rounded to whole hours.
pub fn dst_period(rule: DstRule, utc_offset_h: f64) -> Option<(i64, i64)> {
    let offset = utc_offset_h.round() as i64;
    match rule {
        DstRule::None => None,
        DstRule::Eu => Some((i64::from(sunday_on_or_before(CUM[3] - 1)) * 24 + 1 + offset,
            i64::from(sunday_on_or_before(CUM[10] - 1)) * 24 + 1 + offset)),
        DstRule::Us => Some((i64::from(sunday_on_or_after(CUM[2]) + 7) * 24 + 2,
            i64::from(sunday_on_or_after(CUM[10])) * 24 + 1)),
    }
}

/// Civil-clock hour of the reference year (0..8759) shown by wall clocks during
/// the given standard-time hour. In the repeated autumn hour both standard hours
/// map to the same civil hour; the skipped spring hour is never read.
pub fn civil_hour(rule: DstRule, utc_offset_h: f64, standard_hour: u32) -> u32 {
    match dst_period(rule, utc_offset_h) {
        Some((start, end)) if (start..end).contains(&i64::from(standard_hour)) => (standard_hour + 1) % 8760,
        _ => standard_hour,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn mapping() {
        // 2025-01-01 00:30 UTC → hour 0; Bogotá (UTC−5) → 19:00 on 31 Dec (hour 8755).
        let t = 1735689600 + 1800;
        assert_eq!(local_hour_of_year(t, 0.0), 0);
        assert_eq!(local_hour_of_year(t, -5.0), 8755);
        assert_eq!(local_interval_hour(t - 1800, 0.0), 0);
        assert_eq!(local_interval_hour(t - 1800, 5.5), 5);
        // A March hour taken from a leap year maps to the same day of the reference year.
        let mar1_2020 = 1583020800 + 1800; // 2020-03-01 00:30 UTC
        assert_eq!(local_hour_of_year(mar1_2020, 0.0), 59 * 24);
        assert_eq!(local_time(59 * 24).month, 3);
        assert_eq!(local_time(0).weekday, 2);
    }

    #[test]
    fn dst_periods_match_the_2025_rules() {
        let day = |m: usize, d: u32| (CUM[m - 1] + d - 1) * 24;
        // EU 2025: 30 March 01:00 UTC to 26 October 01:00 UTC; at UTC+1 that is 02:00 standard time.
        assert_eq!(dst_period(DstRule::Eu, 1.0), Some((i64::from(day(3, 30)) + 2, i64::from(day(10, 26)) + 2)));
        // US 2025: 9 March 02:00 to 2 November 01:00 standard time.
        assert_eq!(dst_period(DstRule::Us, -5.0), Some((i64::from(day(3, 9)) + 2, i64::from(day(11, 2)) + 1)));
        assert_eq!(dst_period(DstRule::None, 1.0), None);
        assert_eq!(local_time(day(3, 30)).weekday, 6);
        assert_eq!(local_time(day(11, 2)).weekday, 6);
    }

    #[test]
    fn civil_hour_shifts_only_inside_the_period() {
        let day = |m: usize, d: u32| (CUM[m - 1] + d - 1) * 24;
        for rule in [DstRule::None, DstRule::Eu, DstRule::Us] {
            assert_eq!(civil_hour(rule, 1.0, 100), 100, "winter {rule:?}");
        }
        let july_noon = day(7, 1) + 12;
        assert_eq!(civil_hour(DstRule::Eu, 1.0, july_noon), july_noon + 1);
        assert_eq!(civil_hour(DstRule::Us, -5.0, july_noon), july_noon + 1);
        assert_eq!(civil_hour(DstRule::None, 1.0, july_noon), july_noon);
        // Last standard hour of 31 December inside no period; a DST hour on the last day of the period.
        assert_eq!(civil_hour(DstRule::Eu, 1.0, 8759), 8759);
        let (start, end) = dst_period(DstRule::Eu, 1.0).unwrap();
        assert_eq!(civil_hour(DstRule::Eu, 1.0, start as u32 - 1), start as u32 - 1);
        assert_eq!(civil_hour(DstRule::Eu, 1.0, start as u32), start as u32 + 1);
        assert_eq!(civil_hour(DstRule::Eu, 1.0, end as u32 - 1), end as u32);
        assert_eq!(civil_hour(DstRule::Eu, 1.0, end as u32), end as u32);
    }
}
