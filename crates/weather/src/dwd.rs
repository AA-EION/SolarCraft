// SPDX-License-Identifier: GPL-3.0-or-later
//! Reader for the DWD test reference year (Testreferenzjahr, TRY) ASCII `.dat` files.
//!
//! Layout (public DWD description): a free-text header block of `key: value` lines
//! (`Rechtswert`, `Hochwert`, `Hoehenlage`, ...), a column-name line, then one whitespace
//! separated row per hour (8760 rows, no 29 February). The parser is header driven: it
//! locates the column-name line by its documented abbreviations and maps columns by name,
//! so the exact column order of a given edition does not matter.
//!
//! Columns used: `MM DD HH` (month, day, hour 1..24), `t` air temperature at 2 m (°C),
//! `p` air pressure (hPa), `WG` wind speed (m/s), `B` direct and `D` diffuse irradiance on
//! the horizontal plane (W/m²). `RW HW` are the grid coordinates, `WR` wind direction,
//! `N` cloud cover, `x` humidity ratio, `RF` relative humidity, `A`/`E` long-wave
//! radiation and `IL` a quality flag; they are accepted and ignored.
//!
//! Time convention: `HH` is 1..24 in MEZ (CET, UTC+1, no daylight saving) and the radiation
//! values are the mean of the hour that ends at `HH`. Hour `HH` therefore covers local
//! `HH-1:00 .. HH:00`; a row is stored as the interval starting at `(HH-1)` MEZ
//! = `(HH-2)` UTC, midpoint 30 minutes later. A TRY is not a calendar year, so a nominal
//! non-leap year ([`NOMINAL_YEAR`]) labels the timestamps.
//!
//! `B` is the direct irradiance on the horizontal plane, so `GHI = B + D`; DNI is derived by
//! the shared importer from GHI and DHI. Missing values (`-999`, `9999`) become NaN.
use crate::import::{finish, local_start, user_provenance, Meta, Row, Stamp};
use crate::{Weather, WeatherError};

/// Calendar year used to label the timestamps of a (non-calendar) reference year.
pub const NOMINAL_YEAR: i64 = 2015;

fn err<T>(m: impl Into<String>) -> Result<T, WeatherError> { Err(WeatherError(m.into())) }

const REQUIRED: [&str; 5] = ["RW", "HW", "MM", "DD", "HH"];

fn is_column_line(line: &str) -> bool {
    let t: Vec<&str> = line.split_whitespace().collect();
    REQUIRED.iter().all(|r| t.contains(r)) && t.len() >= 7
}

/// True when the text has a TRY column-name line (`RW HW MM DD HH t p ...`) in its first 80 lines.
pub fn looks_like_dwd_try(text: &str) -> bool { text.lines().take(80).any(is_column_line) }

fn first_number(s: &str) -> Option<f64> {
    s.split(|c: char| c.is_whitespace() || c == '°').find_map(|t| t.replace(',', ".").parse::<f64>().ok())
}

/// Missing-value sentinels of the DWD files.
fn value(s: &str) -> f64 {
    s.parse::<f64>().ok().filter(|v| v.is_finite() && *v > -998.5 && *v < 9998.5).unwrap_or(f64::NAN)
}

/// ETRS89 / LAEA Europe (EPSG:3035) inverse, GRS80. Returns (latitude°, longitude°).
pub(crate) fn laea_inverse(e_m: f64, n_m: f64) -> (f64, f64) {
    let (a, e2) = (6_378_137.0_f64, 0.006_694_380_022_900_787_f64);
    let e = e2.sqrt();
    let q = |phi: f64| { let s = phi.sin(); (1.0 - e2) * (s / (1.0 - e2 * s * s) - ((1.0 - e * s) / (1.0 + e * s)).ln() / (2.0 * e)) };
    let (phi0, lam0) = (52.0_f64.to_radians(), 10.0_f64.to_radians());
    let qp = q(std::f64::consts::FRAC_PI_2);
    let beta0 = (q(phi0) / qp).asin();
    let rq = a * (qp / 2.0).sqrt();
    let d = a * (phi0.cos() / (1.0 - e2 * phi0.sin().powi(2)).sqrt()) / (rq * beta0.cos());
    let (x, y) = (e_m - 4_321_000.0, n_m - 3_210_000.0);
    let rho = ((x / d).powi(2) + (d * y).powi(2)).sqrt();
    if rho == 0.0 { return (52.0, 10.0); }
    let ce = 2.0 * (rho / (2.0 * rq)).asin();
    let beta = (ce.cos() * beta0.sin() + d * y * ce.sin() * beta0.cos() / rho).asin();
    let lam = lam0 + (x * ce.sin()).atan2(d * rho * beta0.cos() * ce.cos() - d * d * y * beta0.sin() * ce.sin());
    let (e4, e6) = (e2 * e2, e2 * e2 * e2);
    let phi = beta + (e2 / 3.0 + 31.0 * e4 / 180.0 + 517.0 * e6 / 5040.0) * (2.0 * beta).sin()
        + (23.0 * e4 / 360.0 + 251.0 * e6 / 3780.0) * (4.0 * beta).sin() + 761.0 * e6 / 45360.0 * (6.0 * beta).sin();
    (phi.to_degrees(), lam.to_degrees())
}

/// Gauss–Krüger (Bessel 1841, 3° zones, zone = first digit of the easting) inverse.
/// The Bessel→WGS84 datum shift (about 100 m) is not applied.
pub(crate) fn gauss_krueger_inverse(rw: f64, hw: f64) -> (f64, f64) {
    let (a, f) = (6_377_397.155_f64, 1.0 / 299.152_812_8_f64);
    let e2 = f * (2.0 - f);
    let ep2 = e2 / (1.0 - e2);
    let zone = (rw / 1.0e6).floor();
    let x = rw - zone * 1.0e6 - 500_000.0;
    let mu = hw / (a * (1.0 - e2 / 4.0 - 3.0 * e2 * e2 / 64.0 - 5.0 * e2.powi(3) / 256.0));
    let e1 = (1.0 - (1.0 - e2).sqrt()) / (1.0 + (1.0 - e2).sqrt());
    let phi1 = mu + (3.0 * e1 / 2.0 - 27.0 * e1.powi(3) / 32.0) * (2.0 * mu).sin()
        + (21.0 * e1 * e1 / 16.0 - 55.0 * e1.powi(4) / 32.0) * (4.0 * mu).sin()
        + 151.0 * e1.powi(3) / 96.0 * (6.0 * mu).sin() + 1097.0 * e1.powi(4) / 512.0 * (8.0 * mu).sin();
    let (s, c) = (phi1.sin(), phi1.cos());
    let t1 = phi1.tan().powi(2);
    let c1 = ep2 * c * c;
    let n1 = a / (1.0 - e2 * s * s).sqrt();
    let r1 = a * (1.0 - e2) / (1.0 - e2 * s * s).powf(1.5);
    let d = x / n1;
    let phi = phi1 - n1 * phi1.tan() / r1 * (d * d / 2.0 - (5.0 + 3.0 * t1 + 10.0 * c1 - 4.0 * c1 * c1 - 9.0 * ep2) * d.powi(4) / 24.0
        + (61.0 + 90.0 * t1 + 298.0 * c1 + 45.0 * t1 * t1 - 252.0 * ep2 - 3.0 * c1 * c1) * d.powi(6) / 720.0);
    let lam = (d - (1.0 + 2.0 * t1 + c1) * d.powi(3) / 6.0 + (5.0 - 2.0 * c1 + 28.0 * t1 - 3.0 * c1 * c1 + 8.0 * ep2 + 24.0 * t1 * t1) * d.powi(5) / 120.0) / c;
    (phi.to_degrees(), 3.0 * zone + lam.to_degrees())
}

/// Parse a DWD TRY `.dat` file. `site` = (latitude, longitude, elevation) used only when the
/// header carries neither geographic coordinates nor convertible grid coordinates.
pub fn parse_dwd_try(text: &str, source_name: &str, site: Option<(f64, f64, f64)>) -> Result<Weather, WeatherError> {
    let text = text.trim_start_matches('\u{feff}');
    let lines: Vec<&str> = text.lines().collect();
    let Some(head) = lines.iter().position(|l| is_column_line(l)) else { return err("DWD TRY: no column-name line (RW HW MM DD HH t p ...) found.") };
    let cols: Vec<&str> = lines[head].split_whitespace().collect();
    let col = |n: &str| cols.iter().position(|c| *c == n);
    let (mm, dd, hh) = (col("MM").unwrap_or(0), col("DD").unwrap_or(0), col("HH").unwrap_or(0));
    let (Some(t_c), Some(b_c), Some(d_c)) = (col("t"), col("B"), col("D")) else { return err("DWD TRY: the columns t (temperature), B (direct) and D (diffuse irradiance) are required.") };
    let (p_c, wg_c, rw_c, hw_c) = (col("p"), col("WG"), col("RW"), col("HW"));

    // Header block: free-text key/value lines.
    let (mut lat, mut lon, mut elev, mut rw, mut hw, mut system) = (None, None, None, None, None, String::new());
    for l in &lines[..head] {
        let Some((k, v)) = l.split_once(':') else { continue };
        let k = k.trim().to_lowercase();
        let n = first_number(v);
        if k.contains("rechtswert") { rw = n; }
        else if k.contains("hochwert") { hw = n; }
        else if k.contains("breite") { lat = n; }
        else if k.contains("laenge") || k.contains("länge") { lon = n; }
        else if k.contains("hoehe") || k.contains("höhe") { elev = n; }
        else if k.contains("koordinatensystem") { system = v.trim().to_string(); }
    }

    let mut rows: Vec<Row> = vec![];
    let mut first_grid: Option<(f64, f64)> = None;
    for (i, l) in lines.iter().enumerate().skip(head + 1) {
        let t = l.trim();
        if t.is_empty() || t.starts_with('*') { continue; }
        let f: Vec<&str> = t.split_whitespace().collect();
        if f.len() != cols.len() { return err(format!("DWD TRY line {}: {} fields, expected {}.", i + 1, f.len(), cols.len())); }
        if first_grid.is_none() {
            if let (Some(r), Some(h)) = (rw_c.and_then(|c| f[c].parse::<f64>().ok()), hw_c.and_then(|c| f[c].parse::<f64>().ok())) { first_grid = Some((r, h)); }
        }
        let int = |c: usize| f[c].parse::<u32>().ok();
        let (Some(m), Some(d), Some(h)) = (int(mm), int(dd), int(hh)) else { return err(format!("DWD TRY line {}: bad month/day/hour.", i + 1)) };
        if !(1..=12).contains(&m) || !(1..=31).contains(&d) || !(1..=24).contains(&h) { return err(format!("DWD TRY line {}: month, day or hour (1..24) out of range.", i + 1)); }
        let (b, dif) = (value(f[b_c]), value(f[d_c]));
        // HH is interval-ending MEZ (UTC+1).
        let start = local_start(NOMINAL_YEAR, m, d, h, 0, Stamp::End) - 3600;
        rows.push(Row {
            start, month: m, day: d, ghi: b + dif, dni: None, dhi: Some(dif), temp: value(f[t_c]),
            wind: wg_c.map(|c| value(f[c])), pressure: p_c.map_or(f64::NAN, |c| value(f[c]) * 100.0),
        });
    }

    let grid = match (rw.zip(hw), first_grid) { (Some(g), _) | (None, Some(g)) => Some(g), _ => None };
    let (mut notes, latitude, longitude);
    notes = vec!["DWD TRY: hour HH (1..24, MEZ = UTC+1) is the interval ending at HH:00; stored as the interval starting at HH-1 MEZ".to_string(),
        format!("Reference year is not a calendar year; timestamps labelled with nominal year {NOMINAL_YEAR}"),
        "GHI = B (direct, horizontal) + D (diffuse); DNI derived from GHI and DHI".to_string()];
    if let (Some(la), Some(lo)) = (lat, lon) {
        (latitude, longitude) = (la, lo);
    } else if let Some((r, h)) = grid {
        // Gauss-Krueger eastings are ~2.5-5.5 million with northings ~5.2-6.1 million; EPSG:3035 northings for Germany are ~2.6-3.6 million.
        let gk = system.to_lowercase().contains("gauss") || (system.is_empty() && h > 4.3e6);
        (latitude, longitude) = if gk { gauss_krueger_inverse(r, h) } else { laea_inverse(r, h) };
        notes.push(format!("Site coordinates converted from {} grid RW {r:.0} / HW {h:.0}", if gk { "Gauss-Krueger (Bessel, no datum shift)" } else { "ETRS89 LAEA (EPSG:3035)" }));
    } else if let Some((la, lo, _)) = site {
        (latitude, longitude) = (la, lo);
        notes.push("Header has no usable coordinates; the project site coordinates are used".into());
    } else {
        return err("DWD TRY: no coordinates in the header and no site given.");
    }
    if !(-90.0..=90.0).contains(&latitude) || !(-180.0..=180.0).contains(&longitude) { return err("DWD TRY: coordinates outside the valid range."); }
    let elevation = elev.or(site.map(|s| s.2)).unwrap_or(f64::NAN);
    let provenance = user_provenance("DWD TRY file", format!("DWD test reference year, {latitude:.3}°, {longitude:.3}°"), source_name, notes);
    finish(rows, Meta { latitude, longitude, elevation, provenance }, false, "DWD TRY")
}

#[cfg(test)]
mod tests {
    use super::*;
    use solarcraft_pv::{civil_from_days, days_from_civil};

    /// Synthetic TRY (invented numbers, not DWD data). Grid coordinates are EPSG:3035 for 52 N, 10 E.
    fn fixture(coords: &str) -> String {
        let mut s = format!("Reference file (synthetic test fixture)\n{coords}Hoehenlage:         100 Meter ueber NN\nArt des TRY:   mittleres Jahr\n***\nRW      HW    MM DD HH     t     p  WR   WG N    x  RF     B     D     A     E IL\n***\n");
        for day in days_from_civil(2001, 1, 1)..days_from_civil(2002, 1, 1) {
            let (_, m, d) = civil_from_days(day);
            for h in 1..=24u32 {
                let (b, dif) = if (8..=17).contains(&h) { (300, 100) } else { (0, 0) };
                s.push_str(&format!("4321500 3210500 {m:2} {d:2} {h:2} {:5.1} 1013.5 180 {:4.1} 4  5.0  80 {b:5} {dif:5}   310   380  1\n", 5.0 + f64::from(h) / 10.0, 2.5));
            }
        }
        s
    }
    const LAEA: &str = "Rechtswert:  4321500 Meter\nHochwert:    3210500 Meter\n";

    #[test]
    fn parses_columns_units_and_site() {
        let w = parse_dwd_try(&fixture(LAEA), "try.dat", None).unwrap();
        assert_eq!(w.hours.len(), 8760);
        assert!((w.latitude - 52.0).abs() < 0.01 && (w.longitude - 10.0).abs() < 0.01, "{} {}", w.latitude, w.longitude);
        assert_eq!(w.elevation, 100.0);
        // Row 10 is HH=11 of 1 January: B 300 + D 100.
        let h = &w.hours[10];
        assert_eq!((h.ghi, h.dhi, h.wind, h.pressure), (400.0, 100.0, 2.5, 101_350.0));
        assert!((h.temp_air - 6.1).abs() < 1e-9);
        assert!(h.dni > 0.0 && h.dni.is_finite());
        assert!(crate::quality_check(&w).missing_values == 0);
        assert!(w.provenance.notes.iter().any(|n| n.contains("converted from ETRS89")));
    }

    #[test]
    fn hour_is_interval_ending_mez() {
        let w = parse_dwd_try(&fixture(LAEA), "try.dat", None).unwrap();
        // HH=1 on 1 Jan covers 00:00-01:00 MEZ = 23:00-00:00 UTC of the previous day.
        let utc_midnight = days_from_civil(NOMINAL_YEAR, 1, 1) * 86400;
        assert_eq!(w.hours[0].unix_start, Some(utc_midnight - 3600));
        assert_eq!(w.hours[0].unix_mid, utc_midnight - 1800);
        // HH=24 on 31 Dec ends 00:00 MEZ of the next year = 23:00 UTC.
        assert_eq!(w.hours[8759].unix_start, Some(days_from_civil(NOMINAL_YEAR + 1, 1, 1) * 86400 - 2 * 3600));
    }

    #[test]
    fn geographic_header_and_missing_values() {
        let text = fixture("Geografische Breite: 48,5 Grad\nGeografische Laenge: 9,25 Grad\n");
        let mut lines: Vec<String> = text.lines().map(String::from).collect();
        let i = lines.iter().position(|l| l.starts_with("4321500") ).unwrap() + 10;
        lines[i] = lines[i].replace("  300   100", "-999 -999").replace("  300 ", "-999 ");
        let w = parse_dwd_try(&lines.join("\n"), "t", None).unwrap();
        assert_eq!((w.latitude, w.longitude), (48.5, 9.25));
        assert!(w.hours[10].ghi.is_nan());
        assert!(w.hours[11].ghi.is_finite());
    }

    #[test]
    fn gauss_krueger_zone_three_and_laea_origin() {
        let (lat, lon) = gauss_krueger_inverse(3_500_000.0, 5_538_000.0);
        assert!((lon - 9.0).abs() < 1e-9 && (lat - 50.0).abs() < 0.05, "{lat} {lon}");
        let (lat, lon) = laea_inverse(4_321_000.0, 3_210_000.0);
        assert!((lat - 52.0).abs() < 1e-9 && (lon - 10.0).abs() < 1e-9);
        // EPSG:3035 reference: Berlin-ish 52.5 N 13.4 E -> about E 4 552 000, N 3 272 000 (±2 km tolerance for this check).
        let (lat, lon) = laea_inverse(4_552_000.0, 3_272_000.0);
        assert!((lat - 52.5).abs() < 0.1 && (lon - 13.4).abs() < 0.1, "{lat} {lon}");
    }

    #[test]
    fn detection_and_errors() {
        assert!(looks_like_dwd_try(&fixture(LAEA)));
        assert_eq!(crate::detect_format(&fixture(LAEA)), crate::TextFormat::DwdTry);
        assert!(parse_dwd_try("nothing", "x", None).is_err());
        let short: String = fixture(LAEA).lines().take(60).map(|l| format!("{l}\n")).collect();
        assert!(parse_dwd_try(&short, "x", None).unwrap_err().0.contains("8760"));
        let no_coords = fixture("").to_string();
        let w = parse_dwd_try(&no_coords, "x", None).unwrap(); // falls back to the per-row RW/HW
        assert!((w.latitude - 52.0).abs() < 0.01);
    }
}
