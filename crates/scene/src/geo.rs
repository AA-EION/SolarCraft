// SPDX-License-Identifier: GPL-3.0-or-later
//! Coordinate entry and local frames (SITE-001): parse decimal degrees, degrees-minutes-seconds and
//! UTM text into latitude/longitude, convert WGS84 <-> UTM (Krueger series, sub-millimetre inside a
//! zone) and map latitude/longitude to the scene's local metre frame.
use crate::P2;
use serde::{Deserialize, Serialize};

const A: f64 = 6_378_137.0;
const F: f64 = 1.0 / 298.257_223_563;
const K0: f64 = 0.9996;
/// Mean earth radius used for curvature and local tangent-plane conversions, metres.
pub const EARTH_RADIUS_M: f64 = 6_371_008.8;

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Utm { pub zone: u32, pub north: bool, pub easting: f64, pub northing: f64 }

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Coordinate {
    pub latitude: f64,
    pub longitude: f64,
    /// `decimal`, `dms` (degrees, minutes, seconds), `dm` (degrees, decimal minutes) or `utm`.
    pub format: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub utm: Option<Utm>,
}

struct Series { alpha: [f64; 4], beta: [f64; 4], delta: [f64; 4], big_a: f64 }

fn series() -> Series {
    let n = F / (2.0 - F);
    let (n2, n3, n4) = (n * n, n * n * n, n.powi(4));
    Series {
        big_a: A / (1.0 + n) * (1.0 + n2 / 4.0 + n4 / 64.0),
        alpha: [n / 2.0 - 2.0 * n2 / 3.0 + 5.0 * n3 / 16.0 + 41.0 * n4 / 180.0, 13.0 * n2 / 48.0 - 3.0 * n3 / 5.0 + 557.0 * n4 / 1440.0, 61.0 * n3 / 240.0 - 103.0 * n4 / 140.0, 49561.0 * n4 / 161280.0],
        beta: [n / 2.0 - 2.0 * n2 / 3.0 + 37.0 * n3 / 96.0 - n4 / 360.0, n2 / 48.0 + n3 / 15.0 - 437.0 * n4 / 1440.0, 17.0 * n3 / 480.0 - 37.0 * n4 / 840.0, 4397.0 * n4 / 161280.0],
        delta: [2.0 * n - 2.0 * n2 / 3.0 - 2.0 * n3 + 116.0 * n4 / 45.0, 7.0 * n2 / 3.0 - 8.0 * n3 / 5.0 - 227.0 * n4 / 45.0, 56.0 * n3 / 15.0 - 136.0 * n4 / 35.0, 4279.0 * n4 / 630.0],
    }
}

fn central_meridian(zone: u32) -> f64 { (f64::from(zone) * 6.0 - 183.0).to_radians() }

/// Standard UTM zone of a position (including the Norway and Svalbard exceptions).
pub fn utm_zone(lat: f64, lon: f64) -> u32 {
    let mut zone = ((lon + 180.0) / 6.0).floor() as i64 + 1;
    if (56.0..64.0).contains(&lat) && (3.0..12.0).contains(&lon) { zone = 32; }
    if (72.0..84.0).contains(&lat) {
        zone = match lon { x if (0.0..9.0).contains(&x) => 31, x if (9.0..21.0).contains(&x) => 33, x if (21.0..33.0).contains(&x) => 35, x if (33.0..42.0).contains(&x) => 37, _ => zone };
    }
    zone.clamp(1, 60) as u32
}

/// WGS84 latitude/longitude to UTM. `zone` forces a zone (otherwise the standard zone is used).
pub fn to_utm(lat: f64, lon: f64, zone: Option<u32>) -> Utm {
    let s = series();
    let zone = zone.unwrap_or_else(|| utm_zone(lat, lon));
    let (phi, dlam) = (lat.to_radians(), lon.to_radians() - central_meridian(zone));
    let n = F / (2.0 - F);
    let q = 2.0 * n.sqrt() / (1.0 + n);
    let t = (phi.sin().atanh() - q * (q * phi.sin()).atanh()).sinh();
    let xi = (t / dlam.cos()).atan();
    let eta = (dlam.sin() / (1.0 + t * t).sqrt()).atanh();
    let (mut e, mut nn) = (eta, xi);
    for j in 1..=4 {
        let k = 2.0 * j as f64;
        e += s.alpha[j - 1] * (k * xi).cos() * (k * eta).sinh();
        nn += s.alpha[j - 1] * (k * xi).sin() * (k * eta).cosh();
    }
    let north = lat >= 0.0;
    Utm { zone, north, easting: 500_000.0 + K0 * s.big_a * e, northing: K0 * s.big_a * nn + if north { 0.0 } else { 10_000_000.0 } }
}

/// UTM to WGS84 `(latitude, longitude)` in degrees.
pub fn from_utm(u: &Utm) -> (f64, f64) {
    let s = series();
    let xi_p = (u.northing - if u.north { 0.0 } else { 10_000_000.0 }) / (K0 * s.big_a);
    let eta_p = (u.easting - 500_000.0) / (K0 * s.big_a);
    let (mut xi, mut eta) = (xi_p, eta_p);
    for j in 1..=4 {
        let k = 2.0 * j as f64;
        xi -= s.beta[j - 1] * (k * xi_p).sin() * (k * eta_p).cosh();
        eta -= s.beta[j - 1] * (k * xi_p).cos() * (k * eta_p).sinh();
    }
    let chi = (xi.sin() / eta.cosh()).asin();
    let mut phi = chi;
    for j in 1..=4 { phi += s.delta[j - 1] * (2.0 * j as f64 * chi).sin(); }
    let lam = central_meridian(u.zone) + eta.sinh().atan2(xi.cos());
    (phi.to_degrees(), lam.to_degrees())
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Tok { Num(f64), Letter(char) }

fn tokenize(text: &str) -> Result<Vec<Tok>, String> {
    let chars: Vec<char> = text.chars().collect();
    let mut out = vec![];
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        let starts_num = c.is_ascii_digit() || ((c == '-' || c == '+' || c == '\u{2212}') && chars.get(i + 1).is_some_and(|d| d.is_ascii_digit() || *d == '.'))
            || (c == '.' && chars.get(i + 1).is_some_and(char::is_ascii_digit));
        if starts_num {
            let mut j = i + 1;
            while j < chars.len() && (chars[j].is_ascii_digit() || chars[j] == '.') { j += 1; }
            let t: String = chars[i..j].iter().collect::<String>().replace('\u{2212}', "-");
            out.push(Tok::Num(t.parse().map_err(|_| format!("'{t}' is not a number"))?));
            i = j;
        } else if c.is_ascii_alphabetic() {
            out.push(Tok::Letter(c.to_ascii_uppercase()));
            i += 1;
        } else { i += 1; } // separators, degree/minute/second marks, commas
    }
    Ok(out)
}

fn finish(lat: f64, lon: f64, format: &str, utm: Option<Utm>) -> Result<Coordinate, String> {
    if !(-90.0..=90.0).contains(&lat) { return Err(format!("latitude {lat} is outside ±90°")); }
    if !(-180.0..=180.0).contains(&lon) { return Err(format!("longitude {lon} is outside ±180°")); }
    Ok(Coordinate { latitude: lat, longitude: lon, format: format.into(), utm })
}

fn parse_utm(toks: &[Tok]) -> Result<Coordinate, String> {
    let mut zone: Option<u32> = None;
    let mut band: Option<char> = None;
    let mut big: Vec<(f64, Option<char>)> = vec![];
    let mut i = 0;
    while i < toks.len() {
        match toks[i] {
            Tok::Num(v) if v.abs() >= 1000.0 => {
                let label = match toks.get(i + 1) { Some(Tok::Letter(c)) if matches!(c, 'E' | 'N') => { i += 1; Some(*c) } _ => None };
                big.push((v, label));
            }
            Tok::Num(v) if zone.is_none() && v.fract() == 0.0 && (1.0..=60.0).contains(&v) => zone = Some(v as u32),
            Tok::Num(v) => return Err(format!("unexpected number {v} in a UTM coordinate")),
            Tok::Letter(c) if zone.is_some() && band.is_none() && big.is_empty() => band = Some(c),
            Tok::Letter(_) => {}
        }
        i += 1;
    }
    let zone = zone.ok_or("a UTM coordinate needs a zone number 1-60 (for example 32U 465000 5241000)")?;
    if big.len() != 2 { return Err("a UTM coordinate needs an easting and a northing".into()); }
    let (e, n) = match (big[0].1, big[1].1) {
        (Some('N'), Some('E')) => (big[1].0, big[0].0),
        _ => (big[0].0, big[1].0),
    };
    let north = match band {
        Some('N') | None => true,
        Some('S') => false,
        Some(b) if ('C'..='X').contains(&b) && b != 'I' && b != 'O' => b >= 'N',
        Some(b) => return Err(format!("'{b}' is not a UTM latitude band or hemisphere")),
    };
    if !(100_000.0..900_000.0).contains(&e) { return Err(format!("easting {e} is outside 100000-900000 m")); }
    if !(0.0..=10_000_000.0).contains(&n) { return Err(format!("northing {n} is outside 0-10000000 m")); }
    let u = Utm { zone, north, easting: e, northing: n };
    let (lat, lon) = from_utm(&u);
    finish(lat, lon, "utm", Some(u))
}

/// One latitude or longitude: degrees with optional minutes and seconds, optional hemisphere letter.
fn angle(nums: &[f64], letter: Option<char>) -> Result<(f64, char, &'static str), String> {
    let (d, m, s) = match nums { [d] => (*d, 0.0, 0.0), [d, m] => (*d, *m, 0.0), [d, m, s] => (*d, *m, *s), _ => return Err("an angle has degrees and optionally minutes and seconds".into()) };
    if nums.len() > 1 && (!(0.0..60.0).contains(&m) || !(0.0..60.0).contains(&s)) { return Err("minutes and seconds must be below 60".into()); }
    if nums.len() > 1 && (d.fract() != 0.0 || (nums.len() == 3 && m.fract() != 0.0)) { return Err("only the last of degrees, minutes, seconds may have decimals".into()); }
    let negative = d < 0.0 || nums[0].to_string().starts_with('-');
    let mut v = d.abs() + m / 60.0 + s / 3600.0;
    if negative || matches!(letter, Some('S' | 'W')) { v = -v; }
    let kind = match nums.len() { 1 => "decimal", 2 => "dm", _ => "dms" };
    // Axis: N/S latitude, E/W longitude, none given.
    Ok((v, letter.unwrap_or('?'), kind))
}

/// Parse a coordinate typed by a person: `47.3769, 8.5417`, `47°22'36.8"N 8°32'30.1"E`,
/// `N 47° 22.614' E 8° 32.502'`, `-33.8688 151.2093`, `32U 465000 5241000`, `32 N 465000 E 5241000 N`.
pub fn parse_coordinate(text: &str) -> Result<Coordinate, String> {
    let text = text.trim();
    if text.is_empty() { return Err("enter a coordinate".into()); }
    let toks = tokenize(text)?;
    if toks.iter().filter(|t| matches!(t, Tok::Num(v) if v.abs() >= 1000.0)).count() >= 2 { return parse_utm(&toks); }
    // Group tokens by hemisphere letters.
    let mut groups: Vec<(Vec<f64>, Option<char>)> = vec![];
    let (mut nums, mut letter): (Vec<f64>, Option<char>) = (vec![], None);
    for t in &toks {
        match *t {
            Tok::Num(v) => nums.push(v),
            Tok::Letter(c) if matches!(c, 'N' | 'S' | 'E' | 'W') => {
                if !nums.is_empty() && letter.is_none() { groups.push((std::mem::take(&mut nums), Some(c))); }
                else if !nums.is_empty() { groups.push((std::mem::take(&mut nums), letter.take())); letter = Some(c); }
                else { letter = Some(c); }
            }
            Tok::Letter(c) => return Err(format!("unexpected '{c}' in a coordinate")),
        }
    }
    if !nums.is_empty() { groups.push((nums, letter)); }
    let any_letter = groups.iter().any(|g| g.1.is_some());
    if !any_letter {
        // No hemisphere letters: split by a comma/semicolon, else evenly.
        let parts: Vec<&str> = text.split([',', ';']).collect();
        let all: Vec<f64> = toks.iter().filter_map(|t| if let Tok::Num(v) = t { Some(*v) } else { None }).collect();
        groups = if parts.len() == 2 && !parts[0].trim().is_empty() && !parts[1].trim().is_empty() && parts.iter().all(|p| tokenize(p).is_ok_and(|t| !t.is_empty())) {
            parts.iter().map(|p| (tokenize(p).unwrap().into_iter().filter_map(|t| if let Tok::Num(v) = t { Some(v) } else { None }).collect(), None)).collect()
        } else if all.len().is_multiple_of(2) && !all.is_empty() && all.len() <= 6 {
            let h = all.len() / 2;
            vec![(all[..h].to_vec(), None), (all[h..].to_vec(), None)]
        } else { return Err("could not read a latitude and longitude; try 47.3769, 8.5417 or 47°22'36.8\"N 8°32'30.1\"E".into()) };
    }
    if groups.len() != 2 { return Err("a coordinate has one latitude and one longitude".into()); }
    let (a, la, ka) = angle(&groups[0].0, groups[0].1)?;
    let (b, lb, kb) = angle(&groups[1].0, groups[1].1)?;
    let lat_first = match (la, lb) {
        ('N' | 'S', 'E' | 'W') | ('N' | 'S', '?') | ('?', 'E' | 'W') | ('?', '?') => true,
        ('E' | 'W', 'N' | 'S') | ('E' | 'W', '?') | ('?', 'N' | 'S') => false,
        _ => return Err("one latitude (N/S) and one longitude (E/W) are needed".into()),
    };
    let (lat, lon) = if lat_first { (a, b) } else { (b, a) };
    let kind = if ka == "dms" || kb == "dms" { "dms" } else if ka == "dm" || kb == "dm" { "dm" } else { "decimal" };
    finish(lat, lon, kind, None)
}

/// Rotate a scene-frame vector (x, y) into true east/north.
pub fn scene_to_true(v: P2, true_north_deg: f64) -> P2 {
    let (s, c) = true_north_deg.to_radians().sin_cos();
    [v[0] * c + v[1] * s, -v[0] * s + v[1] * c]
}

/// Rotate a true east/north vector into the scene frame.
pub fn true_to_scene(v: P2, true_north_deg: f64) -> P2 {
    let (s, c) = true_north_deg.to_radians().sin_cos();
    [v[0] * c - v[1] * s, v[0] * s + v[1] * c]
}

/// Latitude/longitude to scene metres around the local origin (tangent plane, exact enough over a few km).
pub fn to_local(origin_lat: f64, origin_lon: f64, true_north_deg: f64, lat: f64, lon: f64) -> P2 {
    let north = (lat - origin_lat).to_radians() * EARTH_RADIUS_M;
    let east = (lon - origin_lon).to_radians() * EARTH_RADIUS_M * origin_lat.to_radians().cos();
    true_to_scene([east, north], true_north_deg)
}

/// Scene metres back to `(latitude, longitude)`.
pub fn from_local(origin_lat: f64, origin_lon: f64, true_north_deg: f64, p: P2) -> (f64, f64) {
    let [east, north] = scene_to_true(p, true_north_deg);
    (origin_lat + (north / EARTH_RADIUS_M).to_degrees(), origin_lon + (east / (EARTH_RADIUS_M * origin_lat.to_radians().cos())).to_degrees())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decimal_dms_and_hemisphere_forms_agree() {
        let want = (47.3769, 8.5417);
        for text in ["47.3769, 8.5417", "47.3769 8.5417", "47.3769 N 8.5417 E", "N 47.3769 E 8.5417", "8.5417 E, 47.3769 N", "47°22'36.84\"N 8°32'30.12\"E", "47 22 36.84 N, 8 32 30.12 E", "N47°22.614' E8°32.502'", "47°22.614'N, 8°32.502'E"] {
            let c = parse_coordinate(text).unwrap_or_else(|e| panic!("{text}: {e}"));
            assert!((c.latitude - want.0).abs() < 2e-6 && (c.longitude - want.1).abs() < 2e-6, "{text}: {c:?}");
        }
        assert_eq!(parse_coordinate("47°22'36.84\"N 8°32'30.12\"E").unwrap().format, "dms");
        assert_eq!(parse_coordinate("N47°22.614' E8°32.502'").unwrap().format, "dm");
        assert_eq!(parse_coordinate("47.3 8.5").unwrap().format, "decimal");
    }

    #[test]
    fn southern_western_and_signed() {
        let c = parse_coordinate("33°52'7\"S 151°12'33\"E").unwrap();
        assert!((c.latitude + 33.8686).abs() < 1e-3 && (c.longitude - 151.2092).abs() < 1e-3);
        let c = parse_coordinate("-33.8688, -70.5").unwrap();
        assert_eq!((c.latitude, c.longitude), (-33.8688, -70.5));
        let c = parse_coordinate("40.7128 N 74.0060 W").unwrap();
        assert!((c.longitude + 74.006).abs() < 1e-9);
        assert!(parse_coordinate("91, 10").is_err() && parse_coordinate("10, 181").is_err());
        assert!(parse_coordinate("47 61 0 N 8 0 0 E").is_err());
        assert!(parse_coordinate("47.1 N 8.1 N").is_err() && parse_coordinate("").is_err() && parse_coordinate("hello").is_err());
    }

    #[test]
    fn utm_parses_and_round_trips() {
        let c = parse_coordinate("31U 448252 5411935").unwrap();
        assert_eq!(c.format, "utm");
        assert!((c.latitude - 48.8584).abs() < 2e-4 && (c.longitude - 2.2945).abs() < 2e-4, "{c:?}");
        let s = parse_coordinate("32 S 465000 4741000").unwrap();
        assert!(s.latitude < 0.0);
        let labelled = parse_coordinate("Zone 32 N 465000mE 5241000mN").unwrap();
        let labelled2 = parse_coordinate("32N 5241000 N 465000 E").unwrap();
        assert!((labelled.latitude - labelled2.latitude).abs() < 1e-9);
        assert!((labelled.latitude - 47.3).abs() < 0.2 && (labelled.longitude - 8.5).abs() < 0.2);
        for (lat, lon) in [(47.3769, 8.5417), (-33.8688, 151.2093), (0.0, 3.0), (64.1, -21.9), (-54.8, -68.3)] {
            let u = to_utm(lat, lon, None);
            let (la, lo) = from_utm(&u);
            assert!((la - lat).abs() < 1e-9 && (lo - lon).abs() < 1e-9, "{lat} {lon}");
        }
        let u = to_utm(0.0, 3.0, None);
        assert_eq!(u.zone, 31);
        assert!((u.easting - 500_000.0).abs() < 1e-6 && u.northing.abs() < 1e-6);
        assert!(parse_coordinate("99 465000 5241000").is_err());
        assert!(parse_coordinate("32U 50 5241000").is_err());
    }

    #[test]
    fn local_frame_round_trip_with_rotation() {
        for tn in [0.0, 25.0, -90.0] {
            let p = to_local(47.0, 8.0, tn, 47.001, 8.002);
            let (la, lo) = from_local(47.0, 8.0, tn, p);
            assert!((la - 47.001).abs() < 1e-9 && (lo - 8.002).abs() < 1e-9);
        }
        let p = to_local(47.0, 8.0, 0.0, 47.001, 8.0);
        assert!(p[0].abs() < 1e-9 && (p[1] - 111.19).abs() < 0.1);
    }
}
