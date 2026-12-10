// SPDX-License-Identifier: GPL-3.0-or-later
//! Readers for TMY3 (NREL/NSRDB CSV) and generic hourly CSV weather files.
//!
//! Both produce one 8760-hour year in the crate's time convention (see the
//! crate docs). A 29 February is dropped with a warning in the provenance
//! notes because SolarCraft simulates a 365-day year. Missing irradiance
//! components are derived from GHI (Erbs) and noted.
use crate::{Hour, Provenance, Weather, WeatherError};
use solarcraft_pv::{civil_from_days, days_from_civil};

fn err<T>(m: impl Into<String>) -> Result<T, WeatherError> { Err(WeatherError(m.into())) }

/// What a timestamp (or the hour column) denotes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stamp {
    /// Start of the hourly interval (hour 0–23).
    Start,
    /// Middle of the interval (for example `00:30`).
    Mid,
    /// End of the interval (hour 1–24, as in EPW and classic TMY3).
    End,
}

impl Stamp {
    pub fn parse(name: &str) -> Option<Self> {
        match name.to_ascii_lowercase().as_str() { "start" => Some(Self::Start), "mid" | "middle" => Some(Self::Mid), "end" => Some(Self::End), _ => None }
    }
    fn to_start(self, instant: i64) -> i64 {
        match self { Self::Start => instant, Self::Mid => instant - 1800, Self::End => instant - 3600 }
    }
}

/// Site data a generic CSV cannot carry itself.
#[derive(Debug, Clone)]
pub struct CsvOptions {
    pub latitude: f64,
    pub longitude: f64,
    /// NaN when unknown.
    pub elevation: f64,
    /// Local standard-time offset the timestamps are expressed in.
    pub utc_offset_h: f64,
    pub stamp: Stamp,
    /// Year for files that have month/day/hour columns but no year column.
    pub year: Option<i32>,
}

pub(crate) struct Row {
    pub(crate) start: i64,
    pub(crate) month: u32,
    pub(crate) day: u32,
    pub(crate) ghi: f64,
    pub(crate) dni: Option<f64>,
    pub(crate) dhi: Option<f64>,
    pub(crate) temp: f64,
    pub(crate) wind: Option<f64>,
    pub(crate) pressure: f64,
}

/// Year (UTC) of the middle of the series, used to label multi-year data.
pub fn weather_year(w: &Weather) -> i32 {
    let t = w.hours.get(w.hours.len() / 2).map_or(0, |h| h.unix_mid);
    civil_from_days(t.div_euclid(86400)).0 as i32
}

fn split_csv(line: &str, delim: char) -> Vec<String> {
    let (mut out, mut cur, mut quoted) = (vec![], String::new(), false);
    for c in line.chars() {
        match c {
            '"' => quoted = !quoted,
            c if c == delim && !quoted => out.push(std::mem::take(&mut cur).trim().to_string()),
            c => cur.push(c),
        }
    }
    out.push(cur.trim().to_string());
    out
}

fn number(s: &str) -> f64 {
    s.trim().parse::<f64>().ok().filter(|v| v.is_finite() && *v > -9990.0).unwrap_or(f64::NAN)
}

fn lower(s: &str) -> String { s.trim().trim_start_matches('\u{feff}').to_ascii_lowercase() }

/// Header names with parenthesised/bracketed units removed and only letters and digits kept.
fn squash(s: &str) -> String {
    let (mut out, mut depth) = (String::new(), 0);
    for c in lower(s).chars() {
        match c { '(' | '[' => depth += 1, ')' | ']' => depth = (depth - 1).max(0), c if depth == 0 && c.is_ascii_alphanumeric() => out.push(c), _ => {} }
    }
    out
}

fn find_column(header: &[String], aliases: &[&str]) -> Option<usize> {
    header.iter().position(|h| { let (raw, sq) = (lower(h), squash(h)); aliases.iter().any(|a| raw == *a || sq == *a) })
}

fn check_unit(header: &str, forbidden: &[&str], what: &str) -> Result<(), WeatherError> {
    let h = lower(header);
    match forbidden.iter().find(|u| h.contains(*u)) {
        Some(u) => err(format!("Column '{header}' looks like {u}; {what} must be given in the documented unit.")),
        None => Ok(()),
    }
}

fn parse_clock(s: &str) -> Option<(u32, u32)> {
    let mut it = s.trim().split(':');
    let h = it.next()?.parse().ok()?;
    let m = it.next().map_or(Some(0), |m| m.parse().ok())?;
    Some((h, m))
}

/// `(year, month, day, hour, minute, explicit UTC offset in hours)`.
fn parse_timestamp(s: &str) -> Option<(i64, u32, u32, u32, u32, Option<f64>)> {
    let s = s.trim().trim_matches('"');
    let (date, rest) = s.split_once(['T', ' ']).unwrap_or((s, "00:00"));
    let d: Vec<&str> = date.split(['-', '/']).collect();
    let [a, b, c] = d.as_slice() else { return None };
    let (y, mo, day) = if a.len() == 4 { (a.parse().ok()?, b.parse().ok()?, c.parse().ok()?) } else { (c.parse().ok()?, a.parse().ok()?, b.parse().ok()?) };
    let rest = rest.trim();
    let (clock, offset) = if let Some(c) = rest.strip_suffix('Z') { (c, Some(0.0)) } else if let Some(i) = rest.rfind(['+', '-']).filter(|&i| i > 0) {
        let (c, o) = rest.split_at(i);
        let sign = if o.starts_with('-') { -1.0 } else { 1.0 };
        let (oh, om) = parse_clock(&o[1..].replace(' ', ""))?;
        (c, Some(sign * (f64::from(oh) + f64::from(om) / 60.0)))
    } else { (rest, None) };
    let (h, m) = parse_clock(clock.trim())?;
    ((1..=12).contains(&mo) && (1..=31).contains(&day) && h <= 24 && m < 60).then_some((y, mo, day, h, m, offset))
}

pub(crate) fn local_start(y: i64, mo: u32, d: u32, h: u32, m: u32, stamp: Stamp) -> i64 {
    stamp.to_start(days_from_civil(y, mo, d) * 86400 + i64::from(h) * 3600 + i64::from(m) * 60)
}

pub(crate) struct Meta { pub(crate) latitude: f64, pub(crate) longitude: f64, pub(crate) elevation: f64, pub(crate) provenance: Provenance }

/// Validate, drop 29 February, derive missing components and build the hourly series.
pub(crate) fn finish(mut rows: Vec<Row>, meta: Meta, contiguous: bool, label: &str) -> Result<Weather, WeatherError> {
    let mut notes = meta.provenance.notes.clone();
    if contiguous {
        // A leap-year file that already omits 29 February jumps from 28 February 23:00 to 1 March 00:00.
        let leap_gap = |a: &Row, b: &Row| b.start - a.start == 3600 + 86400 && (a.month, a.day, b.month) == (2, 28, 3);
        if let Some(i) = rows.windows(2).position(|p| p[1].start - p[0].start != 3600 && !leap_gap(&p[0], &p[1])) {
            return err(format!("{label}: rows {} and {} are not consecutive hours.", i + 1, i + 2));
        }
    }
    let before = rows.len();
    rows.retain(|r| !(r.month == 2 && r.day == 29));
    if before != rows.len() {
        notes.push(format!("Warning: {} rows of 29 February dropped (SolarCraft simulates a 365-day year).", before - rows.len()));
    }
    if rows.len() != 8760 {
        return err(format!("{label}: expected 8760 hourly rows, found {}.", rows.len()));
    }
    if let Some(i) = rows.iter().position(|r| r.ghi > 2000.0 || r.temp.abs() > 100.0 || r.wind.is_some_and(|w| w > 100.0)) {
        return err(format!("{label}: row {} has an implausible value (GHI > 2000, |temperature| > 100 or wind > 100); check the units (W/m², °C, m/s).", i + 1));
    }
    let obs = solarcraft_pv::spa::Observer::new(meta.latitude, meta.longitude, if meta.elevation.is_finite() { meta.elevation } else { 0.0 });
    let (mut derived_dni, mut derived_dhi, mut default_wind) = (false, false, false);
    let hours = rows.iter().map(|r| {
        let mid = r.start + 1800;
        let (dni, dhi) = match (r.dni, r.dhi) {
            (Some(n), Some(d)) => (n, d),
            _ if !r.ghi.is_finite() => (f64::NAN, f64::NAN),
            (dni, dhi) => {
                let z = solarcraft_pv::spa::solar_position(mid as f64, &obs, 69.0).apparent_zenith;
                let cz = z.to_radians().cos();
                let e0 = solarcraft_pv::irradiance::dni_extra(f64::from(solarcraft_pv::day_of_year_utc(mid as f64)), 1366.1);
                let ghi = r.ghi.max(0.0);
                match (dni, dhi) {
                    (Some(n), None) => { derived_dhi = true; (n, (ghi - n * cz.max(0.0)).clamp(0.0, ghi)) }
                    (None, Some(d)) => { derived_dni = true; (if cz > 0.065 { ((ghi - d) / cz).clamp(0.0, e0) } else { 0.0 }, d) }
                    _ => { derived_dni = true; derived_dhi = true; solarcraft_pv::irradiance::erbs(ghi, z, e0) }
                }
            }
        };
        if r.wind.is_none() { default_wind = true; }
        Hour { unix_mid: mid, unix_start: Some(r.start), ghi: r.ghi, dni, dhi, temp_air: r.temp, wind: r.wind.unwrap_or(1.0), pressure: r.pressure }
    }).collect();
    if derived_dni || derived_dhi {
        notes.push(match (derived_dni, derived_dhi) {
            (true, true) => "DNI and DHI derived from GHI with the Erbs model".into(),
            (true, false) => "DNI derived from GHI and DHI".into(),
            _ => "DHI derived from GHI and DNI".into(),
        });
    }
    if default_wind { notes.push("Warning: no wind speed column; 1 m/s assumed".into()); }
    let mut provenance = meta.provenance;
    provenance.notes = notes;
    Ok(Weather { latitude: meta.latitude, longitude: meta.longitude, elevation: meta.elevation, horizon_applied: false, provenance, hours })
}

pub(crate) fn user_provenance(provider: &str, dataset: String, source: &str, notes: Vec<String>) -> Provenance {
    Provenance { provider: provider.into(), dataset, url: source.into(), retrieved_unix: crate::now(), licence: "As supplied by the user; check the file's source licence.".into(), notes }
}

/// Parse a TMY3 file: either the classic NREL layout
/// (`USAF,Name,State,TZ,Lat,Lon,Elev` then `Date (MM/DD/YYYY),Time (HH:MM),…`, hour-ending)
/// or the NSRDB CSV layout (`Source,Location ID,…` metadata names and values, then
/// `Year,Month,Day,Hour,Minute,…`). The NSRDB layout has two header lines (names, values) before the column names; classic TMY3 has one.
pub fn parse_tmy3(text: &str, source_name: &str) -> Result<Weather, WeatherError> {
    let mut lines = text.trim_start_matches('\u{feff}').lines();
    let first = split_csv(lines.next().unwrap_or(""), ',');
    let nsrdb = first.first().is_some_and(|f| lower(f) == "source");
    // NSRDB: names line, values line, column line. Classic NREL TMY3: values line, column line.
    let (names, values) = if nsrdb { (first, split_csv(lines.next().unwrap_or(""), ',')) } else { (vec![], first) };
    let Some(columns) = lines.next().map(|l| split_csv(l, ',')) else { return err("TMY3: the file needs its header lines and a column header line.") };
    let meta_num = |keys: &[&str]| -> Option<f64> {
        let i = names.iter().position(|n| keys.contains(&lower(n).as_str()))?;
        values.get(i)?.parse().ok()
    };
    let (lat, lon, elevation, tz) = if nsrdb {
        let (Some(lat), Some(lon)) = (meta_num(&["latitude"]), meta_num(&["longitude"])) else { return err("TMY3: latitude or longitude missing from the header.") };
        (lat, lon, meta_num(&["elevation"]).unwrap_or(f64::NAN), meta_num(&["time zone", "local time zone"]).unwrap_or(0.0))
    } else {
        let at = |i: usize| values.get(i).and_then(|v| v.parse::<f64>().ok());
        let (Some(tz), Some(lat), Some(lon)) = (at(3), at(4), at(5)) else { return err("TMY3: the first line must be 'USAF,Name,State,TZ,Latitude,Longitude,Elevation' (classic) or NSRDB metadata names.") };
        (lat, lon, at(6).unwrap_or(f64::NAN), tz)
    };
    if !(-90.0..=90.0).contains(&lat) || !(-180.0..=180.0).contains(&lon) || !(-14.0..=14.0).contains(&tz) {
        return err("TMY3: latitude, longitude or time zone outside the valid range.");
    }
    let col = |aliases: &[&str]| find_column(&columns, aliases);
    let starts = |prefix: &str| columns.iter().position(|c| lower(c).starts_with(prefix));
    let (ghi_c, dni_c, dhi_c, temp_c, wind_c, pres_c) = if nsrdb {
        (col(&["ghi"]), col(&["dni"]), col(&["dhi"]), col(&["temperature", "temp", "tdry"]), col(&["windspeed", "wspd"]), col(&["pressure", "pres"]))
    } else {
        (starts("ghi (w"), starts("dni (w"), starts("dhi (w"), starts("dry-bulb"), starts("wspd"), starts("pressure"))
    };
    let (Some(ghi_c), Some(temp_c)) = (ghi_c, temp_c) else { return err("TMY3: GHI or temperature column not found.") };
    let mut rows = vec![];
    for (n, line) in lines.enumerate().filter(|(_, l)| !l.trim().is_empty()) {
        let f = split_csv(line, ',');
        let get = |c: Option<usize>| c.and_then(|c| f.get(c)).map_or(f64::NAN, |s| number(s));
        let (mo, d, instant) = if nsrdb {
            let at = |name: &str| col(&[name]).and_then(|c| f.get(c)).and_then(|s| s.trim().parse::<i64>().ok());
            let (Some(y), Some(mo), Some(d), Some(h)) = (at("year"), at("month"), at("day"), at("hour")) else { return err(format!("TMY3 row {}: bad Year/Month/Day/Hour.", n + if nsrdb { 4 } else { 3 })) };
            let minute = at("minute").unwrap_or(0);
            // NSRDB stamps a :30 minute for interval midpoints and :00 for interval starts.
            let stamp = if minute == 30 { Stamp::Mid } else { Stamp::Start };
            (mo as u32, d as u32, local_start(y, mo as u32, d as u32, h as u32, minute as u32, stamp))
        } else {
            let (Some(date), Some(clock)) = (f.first().and_then(|s| parse_timestamp(s)), f.get(1).and_then(|s| parse_clock(s))) else { return err(format!("TMY3 row {}: bad date or time.", n + if nsrdb { 4 } else { 3 })) };
            // Classic TMY3 hours are hour-ending (01:00–24:00).
            (date.1, date.2, local_start(date.0, date.1, date.2, clock.0, clock.1, Stamp::End))
        };
        let pressure = get(pres_c) * 100.0;
        rows.push(Row { start: instant - (tz * 3600.0).round() as i64, month: mo, day: d, ghi: get(Some(ghi_c)), dni: dni_c.map(|_| get(dni_c)), dhi: dhi_c.map(|_| get(dhi_c)), temp: get(Some(temp_c)), wind: wind_c.map(|_| get(wind_c)), pressure });
    }
    // A typical meteorological year mixes months from different years, so rows are not contiguous in real time.
    let loc = if nsrdb { format!("NSRDB location {}", values.get(1).map_or("", String::as_str)) } else { values.get(1).cloned().unwrap_or_default() };
    let notes = vec![format!("Time zone {tz:+} h; {}", if nsrdb { "midpoint (:30) or interval-start (:00) stamps as in the file" } else { "hour-ending stamps converted to midpoints" })];
    finish(rows, Meta { latitude: lat, longitude: lon, elevation, provenance: user_provenance(if nsrdb { "NSRDB TMY CSV file" } else { "TMY3 file" }, loc, source_name, notes) }, false, "TMY3")
}

/// Parse a generic hourly CSV and return one `Weather` per calendar year found.
///
/// Header-mapped columns (case-insensitive, units in brackets ignored):
/// `timestamp`/`time`/`datetime` or `month`+`day`+`hour` (optional `year`, `minute`);
/// `ghi`; optional `dhi`, `dni`; `temperature`/`temp_air`/`tamb`; `wind_speed`/`ws`.
/// Units are W/m², °C and m/s. Delimiter: comma, semicolon or tab.
pub fn parse_generic_csv_years(text: &str, source_name: &str, o: &CsvOptions) -> Result<Vec<Weather>, WeatherError> {
    let mut lines = text.trim_start_matches('\u{feff}').lines().filter(|l| !l.trim().is_empty() && !l.trim_start().starts_with('#'));
    let head = lines.next().ok_or_else(|| WeatherError("CSV is empty.".into()))?;
    let delim = [',', ';', '\t'].into_iter().max_by_key(|d| head.matches(*d).count()).unwrap_or(',');
    let header = split_csv(head, delim);
    let ts_c = find_column(&header, &["timestamp", "time", "datetime", "datetimeutc", "datetimelocal", "date/time", "dateandtime", "timeutc", "timelocal", "time(utc)"]);
    let (mo_c, d_c, h_c) = (find_column(&header, &["month", "mo", "mon"]), find_column(&header, &["day", "dayofmonth"]), find_column(&header, &["hour", "hr", "hourofday"]));
    let (y_c, min_c) = (find_column(&header, &["year", "yr"]), find_column(&header, &["minute", "min"]));
    if ts_c.is_none() && (mo_c.is_none() || d_c.is_none() || h_c.is_none()) {
        return err("CSV needs a timestamp column or month, day and hour columns.");
    }
    let ghi_c = find_column(&header, &["ghi", "g(h)", "gh", "globalhorizontalirradiance", "globalhorizontal", "globalirradiance"]).ok_or_else(|| WeatherError("CSV needs a GHI column.".into()))?;
    let dhi_c = find_column(&header, &["dhi", "gd(h)", "diffusehorizontalirradiance", "diffusehorizontal", "diffuseirradiance"]);
    let dni_c = find_column(&header, &["dni", "gb(n)", "directnormalirradiance", "directnormal", "beamnormalirradiance"]);
    let temp_c = find_column(&header, &["temperature", "temp", "tempair", "tamb", "t2m", "tair", "airtemp", "airtemperature", "ambienttemperature", "drybulb", "ta", "t"]).ok_or_else(|| WeatherError("CSV needs an ambient temperature column.".into()))?;
    let wind_c = find_column(&header, &["windspeed", "wind", "ws", "ws10m", "wspd", "windvelocity"]);
    let pres_c = find_column(&header, &["pressure", "surfacepressure", "sp", "pressurepa"]);
    check_unit(&header[ghi_c], &["kwh", "mj", "kw/m"], "GHI")?;
    check_unit(&header[temp_c], &["°f", "(f)", "kelvin", "(k)"], "temperature")?;
    if let Some(c) = wind_c { check_unit(&header[c], &["km/h", "mph", "kn", "knot"], "wind speed")?; }

    // Pressure in hPa/mbar unless the header says Pa.
    let pres_scale = pres_c.map_or(100.0, |c| { let h = lower(&header[c]); if h.contains("pa") && !h.contains("hpa") && !h.contains("kpa") { 1.0 } else if h.contains("kpa") { 1000.0 } else { 100.0 } });
    let mut years: Vec<(i64, Vec<Row>)> = vec![];
    for (n, line) in lines.enumerate() {
        let f = split_csv(line, delim);
        let row_no = n + 2;
        let cell = |c: usize| f.get(c).map(String::as_str).unwrap_or("");
        let (y, mo, d, h, m, explicit) = if let Some(c) = ts_c {
            parse_timestamp(cell(c)).ok_or_else(|| WeatherError(format!("CSV row {row_no}: cannot read timestamp '{}'.", cell(c))))?
        } else {
            let int = |c: Option<usize>, what: &str| c.and_then(|c| cell(c).trim().parse::<f64>().ok()).map(|v| v as i64)
                .ok_or_else(|| WeatherError(format!("CSV row {row_no}: bad {what}.")));
            let y = match y_c { Some(c) => cell(c).trim().parse::<i64>().map_err(|_| WeatherError(format!("CSV row {row_no}: bad year.")))?, None => i64::from(o.year.unwrap_or(2025)) };
            let (mo, d, h) = (int(mo_c, "month")?, int(d_c, "day")?, int(h_c, "hour")?);
            let minute = if min_c.is_some() { int(min_c, "minute")? } else { 0 };
            if !(1..=12).contains(&mo) || !(1..=31).contains(&d) || !(0..=24).contains(&h) { return err(format!("CSV row {row_no}: month, day or hour out of range.")); }
            (y, mo as u32, d as u32, h as u32, minute as u32, None)
        };
        if o.stamp == Stamp::Start && h == 24 { return err(format!("CSV row {row_no}: hour 24 found; the timestamp convention must be 'end'.")); }
        let start_local = local_start(y, mo, d, h, m, o.stamp);
        let off = explicit.unwrap_or(o.utc_offset_h);
        let (ly, lm, ld) = civil_from_days(start_local.div_euclid(86400));
        let get = |c: Option<usize>| c.map_or(f64::NAN, |c| number(cell(c)));
        let row = Row { start: start_local - (off * 3600.0).round() as i64, month: lm, day: ld, ghi: get(Some(ghi_c)),
            dni: dni_c.map(|c| number(cell(c))), dhi: dhi_c.map(|c| number(cell(c))), temp: get(Some(temp_c)),
            wind: wind_c.map(|c| number(cell(c))), pressure: get(pres_c) * pres_scale };
        match years.last_mut() { Some((year, rows)) if *year == ly => rows.push(row), _ => years.push((ly, vec![row])) }
    }
    if years.is_empty() { return err("CSV has no data rows."); }
    let mut out = vec![];
    for (year, rows) in years {
        let notes = vec![format!("Timestamps in local standard time UTC{:+} h, {} convention", o.utc_offset_h,
            match o.stamp { Stamp::Start => "interval-start", Stamp::Mid => "midpoint", Stamp::End => "interval-end" })];
        let provenance = user_provenance("Hourly CSV file", format!("Year {year}"), source_name, notes);
        out.push(finish(rows, Meta { latitude: o.latitude, longitude: o.longitude, elevation: o.elevation, provenance }, true, &format!("CSV year {year}"))?);
    }
    Ok(out)
}

/// Parse a single-year generic CSV (an error if the file spans several years).
pub fn parse_generic_csv(text: &str, source_name: &str, o: &CsvOptions) -> Result<Weather, WeatherError> {
    let mut years = parse_generic_csv_years(text, source_name, o)?;
    if years.len() != 1 { return err(format!("The CSV spans {} years; import it as multi-year weather.", years.len())); }
    Ok(years.remove(0))
}

/// File layouts recognised by [`detect_format`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextFormat { PvgisJson, Epw, Tmy3, Csv, DwdTry }

pub fn detect_format(text: &str) -> TextFormat {
    let t = text.trim_start_matches('\u{feff}').trim_start();
    if t.starts_with('{') { return TextFormat::PvgisJson; }
    let mut lines = t.lines();
    let first = lines.next().unwrap_or("");
    if first.starts_with("LOCATION,") { return TextFormat::Epw; }
    if crate::dwd::looks_like_dwd_try(t) { return TextFormat::DwdTry; }
    let second = lines.next().unwrap_or("");
    let f1 = split_csv(first, ',');
    let nsrdb = f1.first().is_some_and(|f| lower(f) == "source") && f1.iter().any(|f| lower(f) == "latitude");
    let classic = f1.len() >= 7 && f1[0].trim().parse::<u64>().is_ok() && f1[4].trim().parse::<f64>().is_ok() && lower(second).starts_with("date");
    if nsrdb || classic { TextFormat::Tmy3 } else { TextFormat::Csv }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn opts() -> CsvOptions { CsvOptions { latitude: 40.0, longitude: -3.7, elevation: 650.0, utc_offset_h: 1.0, stamp: Stamp::Start, year: None } }

    /// A synthetic year of hourly rows: `ts` formats the (y, m, d, h) of each row.
    fn rows(year: i64, leap_day: bool, ts: impl Fn(i64, u32, u32, u32) -> String) -> String {
        let mut out = String::new();
        let start = days_from_civil(year, 1, 1);
        let end = days_from_civil(year + 1, 1, 1);
        for day in start..end {
            let (y, m, d) = civil_from_days(day);
            if m == 2 && d == 29 && !leap_day { continue; }
            for h in 0..24 {
                let ghi = if (7..18).contains(&h) { 500.0 } else { 0.0 };
                out.push_str(&format!("{},{ghi},{},{}\n", ts(y, m, d, h), 15.0 + f64::from(h) / 4.0, 2.0));
            }
        }
        out
    }

    #[test]
    fn generic_csv_maps_columns_and_derives_components() {
        let csv = format!("timestamp,GHI [W/m2],Temperature (°C),Wind Speed (m/s)\n{}", rows(2023, false, |y, m, d, h| format!("{y}-{m:02}-{d:02} {h:02}:00")));
        let w = parse_generic_csv(&csv, "x.csv", &opts()).unwrap();
        assert_eq!(w.hours.len(), 8760);
        // 2023-01-01 00:00 at UTC+1 starts at 2022-12-31 23:00 UTC.
        assert_eq!(w.hours[0].unix_start, Some(days_from_civil(2023, 1, 1) * 86400 - 3600));
        assert_eq!(w.hours[0].unix_mid, w.hours[0].unix_start.unwrap() + 1800);
        assert_eq!((w.hours[10].ghi, w.hours[10].wind, w.hours[10].temp_air), (500.0, 2.0, 17.5));
        assert!(w.hours[10].dni.is_finite() && w.hours[10].dhi <= 500.0 && w.hours[10].dhi >= 0.0);
        assert!(w.provenance.notes.iter().any(|n| n.contains("Erbs")));
        assert_eq!(weather_year(&w), 2023);
        assert!(crate::quality_check(&w).missing_values == 0);
    }

    #[test]
    fn generic_csv_month_day_hour_layout_with_given_dhi_dni() {
        let mut csv = String::from("Month;Day;Hour;GHI;DNI;DHI;Tamb;WS\n");
        for line in rows(2022, false, |_, m, d, h| format!("{m};{d};{}", h + 1)).lines() {
            let c: Vec<_> = line.split(',').collect();
            csv.push_str(&format!("{};{};{};{};{};{}\n", c[0], c[1], if c[1] == "0" { "0" } else { "300" }, "100", c[2], c[3]));
        }
        let mut o = opts();
        o.stamp = Stamp::End;
        o.year = Some(2022);
        let w = parse_generic_csv(&csv, "x.csv", &o).unwrap();
        assert_eq!(w.hours[0].unix_start, Some(days_from_civil(2022, 1, 1) * 86400 - 3600));
        assert_eq!((w.hours[10].dni, w.hours[10].dhi), (300.0, 100.0));
        assert!(!w.provenance.notes.iter().any(|n| n.contains("Erbs")));
        o.stamp = Stamp::Start;
        assert!(parse_generic_csv(&csv, "x.csv", &o).unwrap_err().0.contains("hour 24"));
    }

    #[test]
    fn leap_year_file_without_29_february_is_accepted() {
        let csv = format!("time,ghi,t_air,ws\n{}", rows(2024, false, |y, m, d, h| format!("{y}-{m:02}-{d:02}T{h:02}:00")));
        let w = parse_generic_csv(&csv, "leap.csv", &opts()).unwrap();
        assert_eq!(w.hours.len(), 8760);
        assert!(!w.provenance.notes.iter().any(|n| n.starts_with("Warning")));
    }

    #[test]
    fn leap_day_is_dropped_with_a_warning() {
        let csv = format!("time,ghi,t_air,ws\n{}", rows(2024, true, |y, m, d, h| format!("{y}-{m:02}-{d:02}T{h:02}:00")));
        let w = parse_generic_csv(&csv, "leap.csv", &opts()).unwrap();
        assert_eq!(w.hours.len(), 8760);
        assert!(w.provenance.notes.iter().any(|n| n.starts_with("Warning") && n.contains("29 February")));
    }

    #[test]
    fn generic_csv_rejects_bad_files() {
        let good = rows(2023, false, |y, m, d, h| format!("{y}-{m:02}-{d:02} {h:02}:00"));
        assert!(parse_generic_csv(&format!("timestamp,ghi,temp_kelvin\n{good}"), "x", &opts()).is_err());
        assert!(parse_generic_csv(&format!("timestamp,ghi\n{good}"), "x", &opts()).unwrap_err().0.contains("temperature"));
        let short: String = good.lines().take(100).map(|l| format!("{l}\n")).collect();
        assert!(parse_generic_csv(&format!("timestamp,ghi,temp,ws\n{short}"), "x", &opts()).unwrap_err().0.contains("8760"));
        let mut gap: Vec<&str> = good.lines().collect();
        gap.remove(50);
        assert!(parse_generic_csv(&format!("timestamp,ghi,temp,ws\n{}", gap.join("\n")), "x", &opts()).unwrap_err().0.contains("consecutive"));
        assert!(parse_generic_csv(&format!("timestamp,ghi,temp,ws\n{}", good.replace("500", "5000")), "x", &opts()).unwrap_err().0.contains("implausible"));
    }

    #[test]
    fn multi_year_csv_splits_into_years() {
        let body: String = [2021, 2022, 2023].iter().map(|y| rows(*y, false, |y, m, d, h| format!("{y}-{m:02}-{d:02} {h:02}:00"))).collect();
        let years = parse_generic_csv_years(&format!("timestamp,ghi,temp,ws\n{body}"), "m.csv", &opts()).unwrap();
        assert_eq!(years.iter().map(weather_year).collect::<Vec<_>>(), vec![2021, 2022, 2023]);
        assert!(parse_generic_csv(&format!("timestamp,ghi,temp,ws\n{body}"), "m.csv", &opts()).unwrap_err().0.contains("3 years"));
    }

    fn tmy3_classic() -> String {
        let mut s = String::from("724940,\"TEST CITY\",CA,-8.0,37.62,-122.4,2\nDate (MM/DD/YYYY),Time (HH:MM),ETR (W/m^2),GHI (W/m^2),GHI source,GHI uncert (%),DNI (W/m^2),DNI source,DNI uncert (%),DHI (W/m^2),DHI source,DHI uncert (%),Dry-bulb (C),Wspd (m/s),Pressure (mbar)\n");
        for (i, day) in (days_from_civil(2001, 1, 1)..days_from_civil(2002, 1, 1)).enumerate() {
            let (_, m, d) = civil_from_days(day);
            // Months come from different source years, as in a TMY.
            let year = 1990 + (m as i64 * 7) % 15;
            let _ = i;
            for h in 1..=24 {
                let ghi = if (8..=17).contains(&h) { 400.0 } else { 0.0 };
                s.push_str(&format!("{m:02}/{d:02}/{year},{h:02}:00,0,{ghi},1,0,{},1,0,{},1,0,12.5,3.5,1010\n", ghi * 0.7, ghi * 0.3));
            }
        }
        s
    }

    #[test]
    fn classic_tmy3_is_hour_ending_local_standard_time() {
        let w = parse_tmy3(&tmy3_classic(), "t.csv").unwrap();
        assert_eq!(w.hours.len(), 8760);
        assert_eq!((w.latitude, w.longitude, w.elevation), (37.62, -122.4, 2.0));
        // Hour 01:00 of 1 January (UTC−8) covers 00:00–01:00 local = 08:00–09:00 UTC; the midpoint is 08:30 UTC.
        let year = 1990 + (7 % 15);
        assert_eq!(w.hours[0].unix_mid, days_from_civil(year, 1, 1) * 86400 + 8 * 3600 + 1800);
        assert_eq!((w.hours[10].ghi, w.hours[10].dni, w.hours[10].dhi, w.hours[10].wind, w.hours[10].pressure), (400.0, 280.0, 120.0, 3.5, 101_000.0));
        assert_eq!(detect_format(&tmy3_classic()), TextFormat::Tmy3);
    }

    #[test]
    fn nsrdb_csv_uses_stamped_minutes() {
        let mut s = String::from("Source,Location ID,City,State,Country,Latitude,Longitude,Time Zone,Elevation,Local Time Zone\nNSRDB,123,X,Y,Z,10.5,-70.25,-4,100,-4\nYear,Month,Day,Hour,Minute,DHI,DNI,GHI,Temperature,Wind Speed,Pressure\n");
        for day in days_from_civil(2020, 1, 1)..days_from_civil(2021, 1, 1) {
            let (y, m, d) = civil_from_days(day);
            if m == 2 && d == 29 { continue; }
            for h in 0..24 { s.push_str(&format!("{y},{m},{d},{h},30,50,200,{},25.0,1.5,1000\n", if (7..18).contains(&h) { 450 } else { 0 })); }
        }
        assert_eq!(detect_format(&s), TextFormat::Tmy3);
        let w = parse_tmy3(&s, "n.csv").unwrap();
        // 00:30 local at UTC−4 is the midpoint of 04:00–05:00 UTC.
        assert_eq!(w.hours[0].unix_mid, days_from_civil(2020, 1, 1) * 86400 + 4 * 3600 + 1800);
        assert_eq!((w.hours[8].ghi, w.hours[8].dni, w.hours[8].dhi, w.elevation), (450.0, 200.0, 50.0, 100.0));
    }

    #[test]
    fn sam_csv_column_names_are_read_like_nsrdb() {
        // SAM weather files share the NSRDB metadata lines but name columns Tdry, Pres, Wspd.
        let mut s = String::from("Source,Location ID,City,State,Country,Latitude,Longitude,Time Zone,Elevation\nSAM,1,X,Y,Z,10.5,-70.25,-4,100\nYear,Month,Day,Hour,Minute,GHI,DNI,DHI,Tdry,Pres,Wspd\n");
        for day in days_from_civil(2019, 1, 1)..days_from_civil(2020, 1, 1) {
            let (y, m, d) = civil_from_days(day);
            for h in 0..24 { s.push_str(&format!("{y},{m},{d},{h},30,{},{},50,21.5,990,4.25\n", if (7..18).contains(&h) { 450 } else { 0 }, if (7..18).contains(&h) { 200 } else { 0 })); }
        }
        let w = parse_tmy3(&s, "sam.csv").unwrap();
        assert_eq!((w.hours[8].temp_air, w.hours[8].wind, w.hours[8].pressure), (21.5, 4.25, 99_000.0));
    }

    #[test]
    fn format_detection() {
        assert_eq!(detect_format("{\"a\":1}"), TextFormat::PvgisJson);
        assert_eq!(detect_format("LOCATION,a,b"), TextFormat::Epw);
        assert_eq!(detect_format("timestamp,ghi,temp\n2020-01-01 00:00,1,2"), TextFormat::Csv);
    }
}
