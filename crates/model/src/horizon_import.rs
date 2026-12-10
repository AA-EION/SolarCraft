// SPDX-License-Identifier: GPL-3.0-or-later
//! Text importers for far-horizon profiles (azimuth, elevation pairs).
//!
//! All three formats reduce to two numeric columns per data line. They differ
//! in how header lines are treated and in the azimuth convention:
//! * `csv`: generic `azimuth,elevation` (comma, semicolon, tab or space); at most
//!   one header line; compass azimuth (0° = north, clockwise) unless a negative
//!   azimuth shows the "0° = south" convention.
//! * `pvsyst_hor`: PVsyst `.hor` text; free header text, then azimuth/height
//!   pairs with 0° = south, east negative, west positive (−180…180).
//! * `two_column`: Meteonorm/Horicatcher-style plain text; non-numeric lines are
//!   ignored; same automatic convention detection as `csv`.
use crate::climate::HorizonProfile;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HorizonFormat { Auto, Csv, PvsystHor, TwoColumn }

impl HorizonFormat {
    pub fn parse(name: &str) -> Option<Self> {
        Some(match name.to_ascii_lowercase().as_str() {
            "auto" => Self::Auto, "csv" => Self::Csv, "pvsyst_hor" | "hor" | "pvsyst" => Self::PvsystHor,
            "two_column" | "twocolumn" | "meteonorm" | "horicatcher" => Self::TwoColumn, _ => return None,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AzimuthConvention { Auto, North, South }

impl AzimuthConvention {
    pub fn parse(name: &str) -> Option<Self> {
        Some(match name.to_ascii_lowercase().as_str() { "auto" => Self::Auto, "north" => Self::North, "south" => Self::South, _ => return None })
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ParsedHorizon { pub points: Vec<[f64; 2]>, pub notes: Vec<String> }

fn numeric_pair(line: &str) -> Option<[f64; 2]> {
    let tokens: Vec<&str> = line.split([',', ';', '\t', ' ']).filter(|t| !t.is_empty()).collect();
    match tokens.as_slice() {
        [a, b] => Some([a.parse().ok()?, b.parse().ok()?]).filter(|p: &[f64; 2]| p.iter().all(|v| v.is_finite())),
        _ => None,
    }
}

/// Parse horizon text into sorted compass-azimuth points (validated).
pub fn parse_horizon(text: &str, format: HorizonFormat, convention: AzimuthConvention) -> Result<ParsedHorizon, String> {
    let format = if format == HorizonFormat::Auto {
        // A `.hor` file announces itself in its header text; otherwise a first
        // non-numeric line means a CSV header.
        if text.lines().take(5).any(|l| l.to_ascii_lowercase().contains("pvsyst")) { HorizonFormat::PvsystHor } else { HorizonFormat::Csv }
    } else { format };
    let mut raw: Vec<[f64; 2]> = vec![];
    let (mut headers, mut notes) = (0usize, vec![]);
    for (i, line) in text.trim_start_matches('\u{feff}').lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') { continue; }
        match numeric_pair(line) {
            Some(point) => raw.push(point),
            None if format == HorizonFormat::Csv && raw.is_empty() && headers == 0 => headers = 1,
            None if format == HorizonFormat::Csv => return Err(format!("Line {}: expected 'azimuth,elevation' in degrees.", i + 1)),
            None => headers += 1,
        }
    }
    if format != HorizonFormat::Csv && headers > 0 { notes.push(format!("{headers} non-numeric header lines ignored")); }
    if raw.is_empty() { return Err("No azimuth/elevation pairs found.".into()); }
    let south = match (format, convention) {
        (_, AzimuthConvention::South) | (HorizonFormat::PvsystHor, AzimuthConvention::Auto) => true,
        (_, AzimuthConvention::North) => false,
        (_, AzimuthConvention::Auto) => raw.iter().any(|p| p[0] < 0.0),
    };
    let mut points = Vec::with_capacity(raw.len());
    for (i, [az, el]) in raw.into_iter().enumerate() {
        let compass = if south {
            if !(-180.0..=180.0).contains(&az) { return Err(format!("Point {}: azimuth {az} must be between −180° and 180° (0° = south).", i + 1)); }
            (az + 180.0).rem_euclid(360.0)
        } else {
            if !(0.0..=360.0).contains(&az) { return Err(format!("Point {}: azimuth {az} must be between 0° and 360° (0° = north).", i + 1)); }
            az.rem_euclid(360.0)
        };
        if !(0.0..=90.0).contains(&el) { return Err(format!("Point {}: elevation {el} must be between 0° and 90°.", i + 1)); }
        points.push([compass, el]);
    }
    notes.push(if south { "azimuth read as 0° = south (east negative) and converted to compass degrees".into() } else { "azimuth read as compass degrees (0° = north, clockwise)".into() });
    points.sort_by(|a, b| a[0].total_cmp(&b[0]));
    let before = points.len();
    points.dedup_by(|b, a| a[0] == b[0] && a[1] == b[1]);
    if points.len() < before { notes.push(format!("{} repeated points dropped (for example −180° and 180°)", before - points.len())); }
    HorizonProfile::validate_points(&points)?;
    Ok(ParsedHorizon { points, notes })
}

#[cfg(test)]
mod tests {
    use super::*;
    use AzimuthConvention::*;

    #[test]
    fn csv_with_header_and_north_convention() {
        let h = parse_horizon("azimuth,elevation\n0,5\n90,10.5\n180,2\n270,8\n", HorizonFormat::Csv, Auto).unwrap();
        assert_eq!(h.points, vec![[0.0, 5.0], [90.0, 10.5], [180.0, 2.0], [270.0, 8.0]]);
        assert!(parse_horizon("0,5\nx,y\n", HorizonFormat::Csv, Auto).unwrap_err().contains("Line 2"));
    }

    #[test]
    fn pvsyst_hor_uses_south_zero_and_drops_wrap_duplicate() {
        let text = "PVsyst horizon file\nName: Test site\nLatitude: 46.2\nAzimuth Height\n-180 4\n-90 12\n0 3\n90 9\n180 4\n";
        let h = parse_horizon(text, HorizonFormat::Auto, Auto).unwrap();
        // east (−90) is compass 90; south (0) is compass 180; ±180 is north.
        assert_eq!(h.points, vec![[0.0, 4.0], [90.0, 12.0], [180.0, 3.0], [270.0, 9.0]]);
        assert!(h.notes.iter().any(|n| n.contains("repeated")));
        let conflict = "-180 4\n0 3\n180 6\n";
        assert!(parse_horizon(conflict, HorizonFormat::PvsystHor, Auto).is_err());
    }

    #[test]
    fn two_column_text_with_prose_lines() {
        let h = parse_horizon("Horizon export\n  0.0   3.5\n 45.0   6.0\n\n350   2\n", HorizonFormat::TwoColumn, Auto).unwrap();
        assert_eq!(h.points, vec![[0.0, 3.5], [45.0, 6.0], [350.0, 2.0]]);
        // Negative azimuth in an automatic read means "0° = south".
        let h = parse_horizon("-90 5\n0 6\n90 7\n", HorizonFormat::TwoColumn, Auto).unwrap();
        assert_eq!(h.points, vec![[90.0, 5.0], [180.0, 6.0], [270.0, 7.0]]);
        assert!(parse_horizon("-90 5\n0 6\n", HorizonFormat::TwoColumn, North).unwrap_err().contains("0° and 360°"));
    }

    #[test]
    fn rejects_bad_elevation_and_conflicts() {
        assert!(parse_horizon("0,5\n90,95\n", HorizonFormat::Csv, Auto).is_err());
        assert!(parse_horizon("0,5\n0,6\n90,1\n", HorizonFormat::Csv, Auto).is_err());
        assert!(parse_horizon("", HorizonFormat::Csv, Auto).is_err());
        assert!(parse_horizon("0,5\n", HorizonFormat::Csv, Auto).is_err());
    }
}
