// SPDX-License-Identifier: GPL-3.0-or-later
//! Built-in holiday rules against an independent reference: python-holidays for 2025 (the tariff
//! reference year), weekdays only. Every difference must be one of the documented exclusions.
use solarcraft_model::holidays::{HolidayCalendar, HolidayRegion};

/// (region, day of year, true when only the reference has it) for the documented differences:
/// one-off or decree-dependent days that the rules leave out, and holidays the built-in set keeps
/// on purpose.
const EXCEPTIONS: &[(&str, u32, bool)] = &[
    ("de-be", 127, true),  // 8 May 2025, one-off 80th anniversary of the end of the war
    ("es-an", 285, true), ("es-ar", 285, true), ("es-as", 285, true), ("es-cl", 285, true), ("es-ex", 285, true), // 13 Oct 2025, regional decree moving the national day off Sunday
    ("es-md", 205, true), ("es-nc", 205, true), ("es-pv", 205, true), // Santiago 25 Jul, set by yearly decree
    ("es-ib", 110, false), ("es-ib", 359, true), // 2025 decree: 26 Dec instead of Easter Monday
    ("es-ri", 110, true),  // 2025 decree: Easter Monday
    ("br", 61, false), ("br", 62, false), ("br", 169, false), // Carnival and Corpus Christi kept (optional days nationally)
    ("nl", 107, true), ("nl", 124, true), // Good Friday and the lustrum Liberation Day (not general days off)
];

#[test]
fn built_in_holidays_match_python_holidays_for_2025_apart_from_documented_exclusions() {
    let reference = include_str!("fixtures/holidays_2025_reference.txt");
    let mut regions = 0;
    for line in reference.lines().filter(|l| !l.starts_with('#')) {
        let (code, days) = line.split_once(' ').unwrap_or((line, ""));
        let expected: Vec<u32> = days.split(',').filter(|d| !d.is_empty()).map(|d| d.parse().unwrap()).collect();
        let region: HolidayRegion = serde_json::from_value(serde_json::json!(code)).unwrap();
        let flags = HolidayCalendar { regions: vec![region], ..Default::default() }.flags();
        // Weekday 6 = Sunday; 1 January 2025 is a Wednesday.
        let ours: Vec<u32> = (0..365u32).filter(|&d| flags[d as usize] && (d + 2) % 7 != 6).collect();
        for &d in &ours {
            if !expected.contains(&d) {
                assert!(EXCEPTIONS.contains(&(code, d, false)), "{code}: day {d} is a holiday only in the built-in rules");
            }
        }
        for &d in &expected {
            if !ours.contains(&d) {
                assert!(EXCEPTIONS.contains(&(code, d, true)), "{code}: day {d} is a holiday only in the reference");
            }
        }
        regions += 1;
    }
    assert_eq!(regions, 46);
}
