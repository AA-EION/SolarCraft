// SPDX-License-Identifier: GPL-3.0-or-later
//! Digital elevation models (LAY-006, SITE-021, SITE-011).
//!
//! Readers: ESRI ASCII grid (`.asc`), XYZ point text (regular or scattered), and single-band GeoTIFF
//! (uncompressed, LZW or deflate strips/tiles, integer or float samples, via the `tiff` crate).
//! A DEM is cropped and resampled around the site into the scene's terrain height grid
//! ([`to_terrain`]); the elevation of the site is the terrain height at the scene origin. The horizon
//! profile is computed by ray-marching over a height grid with earth-curvature correction
//! ([`horizon_profile`]).
//!
//! Georeferencing: geographic DEMs (degrees) are projected on the tangent plane at the site; projected
//! DEMs (metres) are placed with an explicit `origin` (DEM coordinates of the scene origin), else
//! with the site's UTM position when that falls inside the DEM, else with the DEM centre at the origin.
use crate::geo::{from_local, to_utm, EARTH_RADIUS_M};
use crate::{Georef, P2};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

/// A regular elevation grid in its source coordinates. Row 0 is the southernmost row.
#[derive(Debug, Clone, PartialEq)]
pub struct Dem {
    /// Coordinates of node (0, 0): cell centre or sample point.
    pub x0: f64,
    pub y0: f64,
    pub dx: f64,
    pub dy: f64,
    pub nx: usize,
    pub ny: usize,
    /// Row-major from the south; `NaN` is "no data".
    pub z: Vec<f64>,
    /// True when x/y are longitude/latitude in degrees.
    pub geographic: bool,
    pub format: &'static str,
}

impl Dem {
    fn bounds(&self) -> (f64, f64, f64, f64) { (self.x0, self.y0, self.x0 + (self.nx - 1) as f64 * self.dx, self.y0 + (self.ny - 1) as f64 * self.dy) }

    /// Bilinear sample in source coordinates; `None` outside the grid or where a corner has no data.
    pub fn sample(&self, x: f64, y: f64) -> Option<f64> {
        let (fx, fy) = ((x - self.x0) / self.dx, (y - self.y0) / self.dy);
        if !(fx >= 0.0 && fy >= 0.0 && fx <= (self.nx - 1) as f64 && fy <= (self.ny - 1) as f64) { return None; }
        let (i, j) = ((fx.floor() as usize).min(self.nx.saturating_sub(2)), (fy.floor() as usize).min(self.ny.saturating_sub(2)));
        let (tx, ty) = (fx - i as f64, fy - j as f64);
        let at = |a: usize, b: usize| self.z[b.min(self.ny - 1) * self.nx + a.min(self.nx - 1)];
        let (a, b, c, d) = (at(i, j), at(i + 1, j), at(i, j + 1), at(i + 1, j + 1));
        if [a, b, c, d].iter().any(|v| v.is_nan()) {
            // Fall back to the nearest valid corner so coastlines and tile edges do not punch holes.
            let near = [(a, tx < 0.5 && ty < 0.5), (b, tx >= 0.5 && ty < 0.5), (c, tx < 0.5 && ty >= 0.5), (d, tx >= 0.5 && ty >= 0.5)];
            return near.iter().find(|(v, nearest)| *nearest && !v.is_nan()).map(|(v, _)| *v);
        }
        Some(a * (1.0 - tx) * (1.0 - ty) + b * tx * (1.0 - ty) + c * (1.0 - tx) * ty + d * tx * ty)
    }

    /// Cell size in metres (the coarser axis), at latitude `lat` for geographic grids.
    pub fn cell_m(&self, lat: f64) -> f64 {
        if self.geographic {
            (self.dx.abs().to_radians() * EARTH_RADIUS_M * lat.to_radians().cos()).max(self.dy.abs().to_radians() * EARTH_RADIUS_M)
        } else { self.dx.abs().max(self.dy.abs()) }
    }
}

fn check_grid(nx: usize, ny: usize) -> Result<(), String> {
    if nx < 2 || ny < 2 { return Err("the elevation grid needs at least 2 x 2 samples".into()); }
    if nx.saturating_mul(ny) > 100_000_000 { return Err("the elevation grid is larger than 100 million samples; crop it first".into()); }
    Ok(())
}

/// ESRI ASCII grid: `ncols nrows xllcorner|xllcenter yllcorner|yllcenter cellsize|dx dy [NODATA_value]`.
pub fn parse_asc(text: &str) -> Result<Dem, String> {
    let mut lines = text.trim_start_matches('\u{feff}').lines().peekable();
    let (mut ncols, mut nrows, mut xll, mut yll, mut dx, mut dy, mut nodata) = (None, None, None, None, None, None, None::<f64>);
    let (mut xcenter, mut ycenter) = (false, false);
    while let Some(line) = lines.peek() {
        let mut it = line.split_whitespace();
        let Some(key) = it.next() else { lines.next(); continue };
        let key = key.to_ascii_lowercase();
        if !key.chars().next().is_some_and(char::is_alphabetic) { break; }
        let v: f64 = it.next().ok_or_else(|| format!("header '{key}' has no value"))?.replace(',', ".").parse().map_err(|_| format!("header '{key}' is not a number"))?;
        match key.as_str() {
            "ncols" => ncols = Some(v as usize), "nrows" => nrows = Some(v as usize),
            "xllcorner" => xll = Some(v), "xllcenter" => { xll = Some(v); xcenter = true; }
            "yllcorner" => yll = Some(v), "yllcenter" => { yll = Some(v); ycenter = true; }
            "cellsize" => { dx = Some(v); dy = Some(v); }
            "dx" => dx = Some(v), "dy" => dy = Some(v),
            "nodata_value" => nodata = Some(v),
            other => return Err(format!("unknown ASCII grid header '{other}'")),
        }
        lines.next();
    }
    let (nx, ny) = (ncols.ok_or("missing ncols")?, nrows.ok_or("missing nrows")?);
    let (dx, dy) = (dx.ok_or("missing cellsize")?, dy.ok_or("missing cellsize")?);
    if !(dx > 0.0 && dy > 0.0) { return Err("cellsize must be positive".into()); }
    check_grid(nx, ny)?;
    let mut top_down: Vec<f64> = Vec::with_capacity(nx * ny);
    for line in lines {
        for tok in line.split_whitespace() {
            let v: f64 = tok.replace(',', ".").parse().map_err(|_| format!("'{tok}' is not a number"))?;
            top_down.push(if nodata.is_some_and(|n| v == n) || !v.is_finite() { f64::NAN } else { v });
        }
    }
    if top_down.len() != nx * ny { return Err(format!("expected {} values ({nx} x {ny}), found {}", nx * ny, top_down.len())); }
    let mut z = vec![f64::NAN; nx * ny];
    for r in 0..ny { z[(ny - 1 - r) * nx..(ny - r) * nx].copy_from_slice(&top_down[r * nx..(r + 1) * nx]); }
    let (x0, y0) = (xll.ok_or("missing xllcorner")? + if xcenter { 0.0 } else { dx / 2.0 }, yll.ok_or("missing yllcorner")? + if ycenter { 0.0 } else { dy / 2.0 });
    Ok(Dem { x0, y0, dx, dy, nx, ny, z, geographic: looks_geographic(x0, y0, dx, nx, ny), format: "asc" })
}

fn looks_geographic(x0: f64, y0: f64, dx: f64, nx: usize, ny: usize) -> bool {
    dx < 1.0 && x0.abs() <= 180.0 && y0.abs() <= 90.0 && x0 + dx * nx as f64 <= 181.0 && y0 + dx * ny as f64 <= 91.0
}

/// XYZ text: one `x y z` triple per line (space, comma, semicolon or tab separated; `#` comments and a
/// header line are skipped). Regular grids are kept as they are; scattered points are interpolated
/// (inverse distance within two mean spacings) onto a grid.
pub fn parse_xyz(text: &str) -> Result<Dem, String> {
    let mut pts: Vec<[f64; 3]> = vec![];
    for line in text.trim_start_matches('\u{feff}').lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') { continue; }
        let v: Vec<f64> = line.split([' ', ',', ';', '\t']).filter(|t| !t.is_empty()).filter_map(|t| t.parse().ok()).collect();
        if v.len() >= 3 && v[..3].iter().all(|x| x.is_finite()) { pts.push([v[0], v[1], v[2]]); }
        else if pts.is_empty() { continue; } // header
        else { return Err(format!("not an 'x y z' line: {line}")); }
    }
    if pts.len() < 4 { return Err("an XYZ file needs at least 4 points".into()); }
    let (mut lo, mut hi) = ([f64::MAX; 2], [f64::MIN; 2]);
    for p in &pts { for k in 0..2 { lo[k] = lo[k].min(p[k]); hi[k] = hi[k].max(p[k]); } }
    let geographic = lo[0] >= -180.0 && hi[0] <= 180.0 && lo[1] >= -90.0 && hi[1] <= 90.0 && (hi[0] - lo[0]) < 5.0 && (hi[1] - lo[1]) < 5.0;
    // Regular grid?
    let mut xs: Vec<f64> = pts.iter().map(|p| p[0]).collect();
    let mut ys: Vec<f64> = pts.iter().map(|p| p[1]).collect();
    let uniq = |v: &mut Vec<f64>| { v.sort_by(f64::total_cmp); let tol = ((v[v.len() - 1] - v[0]).abs() * 1e-9).max(1e-12); v.dedup_by(|a, b| (*a - *b).abs() <= tol); };
    uniq(&mut xs); uniq(&mut ys);
    let steps = |v: &[f64]| -> Option<f64> {
        if v.len() < 2 { return None; }
        let step = (v[v.len() - 1] - v[0]) / (v.len() - 1) as f64;
        v.windows(2).all(|w| ((w[1] - w[0]) - step).abs() <= step * 1e-6).then_some(step)
    };
    if let (Some(sx), Some(sy)) = (steps(&xs), steps(&ys)) {
        if xs.len() * ys.len() >= pts.len() && xs.len() * ys.len() <= pts.len() * 2 {
            let (nx, ny) = (xs.len(), ys.len());
            check_grid(nx, ny)?;
            let mut z = vec![f64::NAN; nx * ny];
            for p in &pts {
                let (i, j) = (((p[0] - xs[0]) / sx).round() as usize, ((p[1] - ys[0]) / sy).round() as usize);
                z[j * nx + i] = p[2];
            }
            return Ok(Dem { x0: xs[0], y0: ys[0], dx: sx, dy: sy, nx, ny, z, geographic, format: "xyz" });
        }
    }
    // Scattered: IDW onto a grid whose spacing is the mean point spacing.
    let (w, h) = (hi[0] - lo[0], hi[1] - lo[1]);
    if w <= 0.0 || h <= 0.0 { return Err("the XYZ points are collinear".into()); }
    let mut cell = (w * h / pts.len() as f64).sqrt();
    while ((w / cell) as usize + 2) * ((h / cell) as usize + 2) > 4_000_000 { cell *= 1.5; }
    let (nx, ny) = ((w / cell).ceil() as usize + 1, (h / cell).ceil() as usize + 1);
    let mut bins: HashMap<(i64, i64), Vec<usize>> = HashMap::new();
    for (k, p) in pts.iter().enumerate() { bins.entry((((p[0] - lo[0]) / cell).floor() as i64, ((p[1] - lo[1]) / cell).floor() as i64)).or_default().push(k); }
    let mut z = vec![f64::NAN; nx * ny];
    let radius = 2.0 * cell;
    for j in 0..ny { for i in 0..nx {
        let (x, y) = (lo[0] + i as f64 * cell, lo[1] + j as f64 * cell);
        let (bi, bj) = (((x - lo[0]) / cell).floor() as i64, ((y - lo[1]) / cell).floor() as i64);
        let (mut num, mut den) = (0.0, 0.0);
        for a in bi - 2..=bi + 2 { for b in bj - 2..=bj + 2 {
            for &k in bins.get(&(a, b)).into_iter().flatten() {
                let d = (pts[k][0] - x).hypot(pts[k][1] - y);
                if d > radius { continue; }
                if d < 1e-9 { num = pts[k][2]; den = 1.0; continue; }
                let wgt = 1.0 / (d * d);
                if den != 1.0 || num == 0.0 { num += wgt * pts[k][2]; den += wgt; }
            }
        } }
        if den > 0.0 { z[j * nx + i] = num / den; }
    } }
    Ok(Dem { x0: lo[0], y0: lo[1], dx: cell, dy: cell, nx, ny, z, geographic, format: "xyz" })
}

/// Single-band GeoTIFF (north-up, scale + tiepoint georeferencing).
pub fn parse_geotiff(bytes: &[u8]) -> Result<Dem, String> {
    use tiff::decoder::{Decoder, DecodingResult};
    use tiff::tags::Tag;
    let mut d = Decoder::new(std::io::Cursor::new(bytes)).map_err(|e| format!("TIFF: {e}"))?;
    let (w, h) = d.dimensions().map_err(|e| format!("TIFF: {e}"))?;
    let (nx, ny) = (w as usize, h as usize);
    check_grid(nx, ny)?;
    let scale = d.get_tag_f64_vec(Tag::ModelPixelScaleTag).map_err(|_| "not a GeoTIFF with a pixel scale (ModelPixelScaleTag); rotated rasters (ModelTransformationTag) are not supported".to_string())?;
    let tie = d.get_tag_f64_vec(Tag::ModelTiepointTag).map_err(|_| "GeoTIFF without a tiepoint".to_string())?;
    if scale.len() < 2 || tie.len() < 6 { return Err("malformed GeoTIFF georeferencing tags".into()); }
    let keys = d.get_tag_u16_vec(Tag::GeoKeyDirectoryTag).unwrap_or_default();
    let key = |id: u16| keys.chunks(4).skip(1).find(|k| k.len() == 4 && k[0] == id && k[1] == 0).map(|k| k[3]);
    let geographic = key(1024) == Some(2);
    let point_is_area = key(1025) != Some(2);
    let nodata = d.get_tag_ascii_string(Tag::GdalNodata).ok().and_then(|s| s.trim_matches(|c: char| c == '\0' || c.is_whitespace()).parse::<f64>().ok());
    let img = d.read_image().map_err(|e| format!("TIFF: {e}"))?;
    let raw: Vec<f64> = match img {
        DecodingResult::U8(v) => v.into_iter().map(f64::from).collect(), DecodingResult::U16(v) => v.into_iter().map(f64::from).collect(),
        DecodingResult::U32(v) => v.into_iter().map(f64::from).collect(), DecodingResult::U64(v) => v.into_iter().map(|x| x as f64).collect(),
        DecodingResult::I8(v) => v.into_iter().map(f64::from).collect(), DecodingResult::I16(v) => v.into_iter().map(f64::from).collect(),
        DecodingResult::I32(v) => v.into_iter().map(f64::from).collect(), DecodingResult::I64(v) => v.into_iter().map(|x| x as f64).collect(),
        DecodingResult::F32(v) => v.into_iter().map(f64::from).collect(), DecodingResult::F64(v) => v,
        _ => return Err("unsupported TIFF sample type".into()),
    };
    if raw.len() != nx * ny { return Err(format!("the TIFF has {} samples for {nx} x {ny} pixels; only single-band elevation rasters are supported", raw.len())); }
    let half = if point_is_area { 0.5 } else { 0.0 };
    let (sx, sy) = (scale[0], scale[1]);
    let x0 = tie[3] + (half - tie[0]) * sx;
    let top_y = tie[4] - (half - tie[1]) * sy; // y of row 0
    let mut z = vec![f64::NAN; nx * ny];
    for r in 0..ny {
        for c in 0..nx {
            let v = raw[r * nx + c];
            z[(ny - 1 - r) * nx + c] = if !v.is_finite() || nodata.is_some_and(|n| v == n) || v < -1.0e30 { f64::NAN } else { v };
        }
    }
    let y0 = top_y - (ny - 1) as f64 * sy;
    Ok(Dem { x0, y0, dx: sx, dy: sy, nx, ny, z, geographic, format: "geotiff" })
}

/// Read a DEM by file name (`.asc`, `.xyz`/`.txt`/`.csv`, `.tif`/`.tiff`), else by content.
pub fn parse(bytes: &[u8], name: &str) -> Result<Dem, String> {
    let ext = name.rsplit('.').next().unwrap_or("").to_ascii_lowercase();
    let is_tiff = bytes.starts_with(b"II*\0") || bytes.starts_with(b"MM\0*") || bytes.starts_with(b"II+\0") || bytes.starts_with(b"MM\0+");
    if is_tiff || matches!(ext.as_str(), "tif" | "tiff" | "gtif") { return parse_geotiff(bytes); }
    let text = String::from_utf8_lossy(bytes);
    let first = text.trim_start_matches('\u{feff}').split_whitespace().next().unwrap_or("").to_ascii_lowercase();
    if ext == "asc" || first == "ncols" { return parse_asc(&text); }
    parse_xyz(&text)
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct TerrainOptions {
    /// Half-width of the square cut out around the site, metres.
    #[serde(default = "default_extent")]
    pub extent_m: f64,
    /// Terrain cell size, metres (default: the DEM cell, at most ~400 cells across).
    #[serde(default)]
    pub cell_m: Option<f64>,
    /// DEM coordinates (x, y) that sit at the scene origin (projected DEMs; lon/lat for geographic ones).
    #[serde(default)]
    pub origin: Option<[f64; 2]>,
}
fn default_extent() -> f64 { 1000.0 }
impl Default for TerrainOptions { fn default() -> Self { TerrainOptions { extent_m: 1000.0, cell_m: None, origin: None } } }

#[derive(Debug, Clone, PartialEq)]
pub struct TerrainGrid {
    pub origin: P2,
    pub cell: f64,
    pub nx: usize,
    pub ny: usize,
    /// Heights relative to the elevation at the scene origin.
    pub heights: Vec<f64>,
    /// Absolute elevation at the scene origin (the site elevation), metres.
    pub site_elevation: f64,
    pub notes: Vec<String>,
}

/// Where the scene origin sits in the DEM's own coordinates, with a note about how it was found.
fn locate(dem: &Dem, g: &Georef, o: &TerrainOptions) -> Result<([f64; 2], String), String> {
    if let Some(origin) = o.origin { return Ok((origin, "origin given".into())); }
    if dem.geographic { return Ok(([g.longitude, g.latitude], "site latitude/longitude".into())); }
    let u = to_utm(g.latitude, g.longitude, None);
    let (x0, y0, x1, y1) = dem.bounds();
    if (x0..=x1).contains(&u.easting) && (y0..=y1).contains(&u.northing) {
        return Ok(([u.easting, u.northing], format!("site UTM position {}{} {:.0} {:.0} (the DEM is read as UTM)", u.zone, if u.north { "N" } else { "S" }, u.easting, u.northing)));
    }
    Ok((((x0 + x1) / 2.0, (y0 + y1) / 2.0).into_pair(), "the site is not inside the DEM when read as UTM; the DEM centre is placed at the scene origin (pass `origin` to choose)".into()))
}

trait IntoPair { fn into_pair(self) -> [f64; 2]; }
impl IntoPair for (f64, f64) { fn into_pair(self) -> [f64; 2] { [self.0, self.1] } }

/// Map a point in the scene frame (metres) to the DEM's coordinates.
struct Mapper<'a> { dem: &'a Dem, origin: [f64; 2], lat: f64, lon: f64, tn: f64 }
impl Mapper<'_> {
    fn to_dem(&self, p: P2) -> [f64; 2] {
        if self.dem.geographic {
            // `origin` is (lon, lat); the tangent plane is anchored at the site.
            let (lat, lon) = from_local(self.lat, self.lon, self.tn, p);
            [lon + (self.origin[0] - self.lon), lat + (self.origin[1] - self.lat)]
        } else {
            let [e, n] = crate::geo::scene_to_true(p, self.tn);
            [self.origin[0] + e, self.origin[1] + n]
        }
    }
}

/// Crop the DEM to a square around the site and resample it into a terrain height grid
/// (bilinear, gaps filled from the nearest valid neighbours). Heights are relative to the site.
pub fn to_terrain(dem: &Dem, g: &Georef, o: &TerrainOptions) -> Result<TerrainGrid, String> {
    if !(o.extent_m >= 10.0 && o.extent_m <= 100_000.0) { return Err("extent_m must be between 10 and 100000 metres".into()); }
    let (origin, how) = locate(dem, g, o)?;
    let src_cell = dem.cell_m(g.latitude);
    let cell = o.cell_m.unwrap_or_else(|| src_cell.max(2.0 * o.extent_m / 399.0));
    if !(cell > 0.0 && cell.is_finite()) { return Err("cell_m must be positive".into()); }
    let side = 2 * (o.extent_m / cell).round().max(1.0) as usize + 1;
    if side * side > 1_000_000 { return Err(format!("{side} x {side} terrain cells is too many; use a larger cell_m or a smaller extent_m")); }
    let (h, half, n) = sample_square(dem, g, origin, cell, o.extent_m);
    let valid = h.iter().filter(|v| !v.is_nan()).count();
    if valid * 2 < h.len() { return Err(format!("the DEM covers only {:.0} % of the {:.0} m square around the site ({how})", 100.0 * valid as f64 / h.len() as f64, 2.0 * o.extent_m)); }
    let mut notes = vec![format!("DEM placed by {how}"), format!("source {} {}x{} samples, cell {:.1} m; terrain {n}x{n}, cell {:.1} m", dem.format, dem.nx, dem.ny, src_cell, cell)];
    let mut h = h;
    let filled = fill_gaps(&mut h, n, n);
    if filled > 0 { notes.push(format!("{filled} terrain nodes without DEM data were filled from their neighbours")); }
    let site = h[half * n + half];
    for v in &mut h { *v -= site; }
    let o0 = -(half as f64) * cell;
    Ok(TerrainGrid { origin: [o0, o0], cell, nx: n, ny: n, heights: h, site_elevation: site, notes })
}

/// Sample the DEM on a square grid of `2 * round(extent / cell) + 1` nodes centred on the scene origin
/// (scene frame; `NaN` where the DEM has no data). Returns the heights, the half width in cells and the side length.
fn sample_square(dem: &Dem, g: &Georef, origin: [f64; 2], cell: f64, extent_m: f64) -> (Vec<f64>, usize, usize) {
    let half = (extent_m / cell).round().max(1.0) as usize;
    let n = 2 * half + 1;
    let mapper = Mapper { dem, origin, lat: g.latitude, lon: g.longitude, tn: g.true_north_deg };
    let o0 = -(half as f64) * cell;
    let mut h = vec![f64::NAN; n * n];
    for j in 0..n { for i in 0..n {
        let q = mapper.to_dem([o0 + i as f64 * cell, o0 + j as f64 * cell]);
        if let Some(v) = dem.sample(q[0], q[1]) { h[j * n + i] = v; }
    } }
    (h, half, n)
}

/// Fill NaN nodes by repeated neighbour averaging; returns how many were filled.
fn fill_gaps(h: &mut [f64], nx: usize, ny: usize) -> usize {
    let missing = h.iter().filter(|v| v.is_nan()).count();
    let mut left = missing;
    while left > 0 {
        let prev = h.to_vec();
        for j in 0..ny { for i in 0..nx {
            if !prev[j * nx + i].is_nan() { continue; }
            let (mut s, mut c) = (0.0, 0);
            for (a, b) in [(i.wrapping_sub(1), j), (i + 1, j), (i, j.wrapping_sub(1)), (i, j + 1)] {
                if a < nx && b < ny && !prev[b * nx + a].is_nan() { s += prev[b * nx + a]; c += 1; }
            }
            if c > 0 { h[j * nx + i] = s / c as f64; }
        } }
        let now = h.iter().filter(|v| v.is_nan()).count();
        if now == left { break; }
        left = now;
    }
    missing - left
}

/// A height grid in the scene or true-north frame (what [`horizon_profile`] marches over).
#[derive(Debug, Clone, Copy)]
pub struct HeightGrid<'a> { pub origin: P2, pub cell: f64, pub nx: usize, pub ny: usize, pub heights: &'a [f64] }

impl HeightGrid<'_> {
    pub fn height(&self, p: P2) -> Option<f64> {
        let (fx, fy) = ((p[0] - self.origin[0]) / self.cell, (p[1] - self.origin[1]) / self.cell);
        if !(fx >= 0.0 && fy >= 0.0 && fx <= (self.nx - 1) as f64 && fy <= (self.ny - 1) as f64) { return None; }
        let (i, j) = ((fx.floor() as usize).min(self.nx - 2), (fy.floor() as usize).min(self.ny - 2));
        let (tx, ty) = (fx - i as f64, fy - j as f64);
        let at = |a: usize, b: usize| self.heights[b * self.nx + a];
        // `NaN` (no data) is returned as `Some(NaN)`: inside the grid, but nothing known there.
        Some(at(i, j) * (1.0 - tx) * (1.0 - ty) + at(i + 1, j) * tx * (1.0 - ty) + at(i, j + 1) * (1.0 - tx) * ty + at(i + 1, j + 1) * tx * ty)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct HorizonOptions {
    /// Azimuth step, degrees (1-10, default 2).
    #[serde(default = "default_step")]
    pub step_deg: f64,
    /// Farthest terrain considered, metres.
    #[serde(default = "default_dist")]
    pub max_distance_m: f64,
    /// Eye height above the ground at the observer, metres.
    #[serde(default = "default_eye")]
    pub eye_height_m: f64,
    /// Atmospheric refraction coefficient k (0 = none; 0.13 is the usual geodetic value).
    #[serde(default)]
    pub refraction: f64,
}
fn default_step() -> f64 { 2.0 }
fn default_dist() -> f64 { 10_000.0 }
fn default_eye() -> f64 { 1.0 }
impl Default for HorizonOptions { fn default() -> Self { HorizonOptions { step_deg: 2.0, max_distance_m: 10_000.0, eye_height_m: 1.0, refraction: 0.0 } } }

/// Horizon elevation per compass azimuth (true north, clockwise) seen from `observer` (grid x, y) by
/// marching rays over the grid at one-cell steps. Terrain height is reduced by the earth-curvature
/// drop `d^2 / (2 R_eff)` with `R_eff = R / (1 - k)`. `true_north_deg` rotates compass azimuths into
/// the grid frame (0 when the grid is north-up). Returns `[azimuth, elevation]` points, elevation
/// clamped to 0..90 degrees.
pub fn horizon_profile(grid: &HeightGrid, observer: P2, true_north_deg: f64, o: &HorizonOptions) -> Result<Vec<[f64; 2]>, String> {
    if !(1.0..=10.0).contains(&o.step_deg) { return Err("step_deg must be between 1 and 10".into()); }
    if !(o.max_distance_m >= grid.cell && o.max_distance_m.is_finite()) { return Err("max_distance_m must be at least one cell".into()); }
    if !(0.0..0.5).contains(&o.refraction) { return Err("refraction must be between 0 and 0.5".into()); }
    let ground = grid.height(observer).filter(|g| !g.is_nan()).ok_or("the observer is outside the terrain or has no data")?;
    let eye = ground + o.eye_height_m.max(0.0);
    let r_eff = EARTH_RADIUS_M / (1.0 - o.refraction);
    let n = (360.0 / o.step_deg).floor() as usize;
    let mut out = Vec::with_capacity(n);
    for k in 0..n {
        let az = k as f64 * o.step_deg;
        let scene_az = (az - true_north_deg).to_radians();
        let dir = [scene_az.sin(), scene_az.cos()];
        let mut best = 0.0f64;
        let mut d = grid.cell;
        while d <= o.max_distance_m {
            let Some(z) = grid.height([observer[0] + dir[0] * d, observer[1] + dir[1] * d]) else { break };
            if z.is_nan() { d += grid.cell; continue; }
            let drop = d * d / (2.0 * r_eff);
            best = best.max(((z - drop - eye) / d).atan().to_degrees());
            d += grid.cell;
        }
        out.push([az, (best.clamp(0.0, 90.0) * 100.0).round() / 100.0]);
    }
    Ok(out)
}

/// Heights of a DEM around the site in the true-north frame for horizon work: absolute elevations, `NaN` where the
/// DEM does not reach (the horizon rays skip those nodes). The site itself must be covered.
pub fn resample_true_north(dem: &Dem, g: &Georef, o: &TerrainOptions) -> Result<TerrainGrid, String> {
    let mut g = g.clone();
    g.true_north_deg = 0.0;
    let (origin, how) = locate(dem, &g, o)?;
    let cell = o.cell_m.unwrap_or_else(|| dem.cell_m(g.latitude).max(2.0 * o.extent_m / 899.0));
    if !(cell > 0.0 && cell.is_finite()) { return Err("cell_m must be positive".into()); }
    let side = 2 * (o.extent_m / cell).round().max(1.0) as usize + 1;
    if side * side > 4_000_000 { return Err(format!("{side} x {side} terrain cells is too many; use a larger cell_m or a smaller extent_m")); }
    let (h, half, n) = sample_square(dem, &g, origin, cell, o.extent_m);
    let site = h[half * n + half];
    if site.is_nan() { return Err(format!("the DEM does not cover the site ({how})")); }
    let covered = h.iter().filter(|v| !v.is_nan()).count();
    let o0 = -(half as f64) * cell;
    let notes = vec![format!("DEM placed by {how}"), format!("{:.0} % of the {:.0} m square is covered by the DEM", 100.0 * covered as f64 / h.len() as f64, 2.0 * o.extent_m), "true-north frame".into()];
    Ok(TerrainGrid { origin: [o0, o0], cell, nx: n, ny: n, heights: h, site_elevation: site, notes })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn georef(lat: f64, lon: f64) -> Georef { Georef { latitude: lat, longitude: lon, elevation: 0.0, true_north_deg: 0.0 } }

    /// 21 x 21 cells of 10 m, plane z = 100 + 0.1 x (x = metres east of the left edge), top row first.
    fn asc_plane(origin_x: f64, origin_y: f64) -> String {
        let mut s = format!("ncols 21\nnrows 21\nxllcorner {origin_x}\nyllcorner {origin_y}\ncellsize 10\nNODATA_value -9999\n");
        for _row in 0..21 { for col in 0..21 { s += &format!("{} ", 100.0 + 0.1 * (col as f64 * 10.0 + 5.0)); } s += "\n"; }
        s
    }

    #[test]
    fn ascii_grid_reads_flips_rows_and_nodata() {
        let text = "ncols 3\nnrows 2\nxllcenter 10\nyllcenter 20\ncellsize 5\nNODATA_value -9999\n1 2 3\n4 -9999 6\n";
        let d = parse_asc(text).unwrap();
        assert_eq!((d.x0, d.y0, d.dx, d.nx, d.ny), (10.0, 20.0, 5.0, 3, 2));
        assert_eq!(d.z[0], 4.0); // south row first
        assert!(d.z[1].is_nan() && d.z[5] == 3.0);
        assert_eq!(d.sample(10.0, 25.0), Some(1.0));
        assert!(parse_asc("ncols 2\nnrows 2\nxllcorner 0\nyllcorner 0\ncellsize 1\n1 2 3\n").is_err());
        assert!(parse_asc("foo 1\n").is_err());
    }

    #[test]
    fn xyz_regular_and_scattered() {
        let mut regular = String::from("x y z\n");
        for j in 0..5 { for i in 0..6 { regular += &format!("{} {} {}\n", 500.0 + i as f64 * 2.0, 100.0 + j as f64 * 2.0, i as f64 + 10.0 * j as f64); } }
        let d = parse_xyz(&regular).unwrap();
        assert_eq!((d.nx, d.ny, d.dx, d.dy), (6, 5, 2.0, 2.0));
        assert_eq!(d.sample(504.0, 104.0), Some(2.0 + 20.0));
        // Scattered points on the plane z = 0.5 x + 0.25 y are reproduced within IDW smoothing.
        let mut scattered = String::new();
        let mut seed = 7u64;
        let mut rnd = || { seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407); (seed >> 33) as f64 / (1u64 << 31) as f64 };
        for _ in 0..800 { let (x, y) = (rnd() * 100.0, rnd() * 100.0); scattered += &format!("{x:.3},{y:.3},{:.3}\n", 0.5 * x + 0.25 * y); }
        let d = parse_xyz(&scattered).unwrap();
        let z = d.sample(50.0, 50.0).unwrap();
        assert!((z - 37.5).abs() < 1.5, "{z}");
        assert!(parse_xyz("1 2 3\n").is_err());
    }

    #[test]
    fn geotiff_reads_float_and_integer_with_georeferencing() {
        use tiff::encoder::{colortype, TiffEncoder};
        use tiff::tags::Tag;
        let (w, h) = (8u32, 6u32);
        let data: Vec<f32> = (0..h).flat_map(|r| (0..w).map(move |c| 200.0 + c as f32 + 10.0 * (h - 1 - r) as f32)).collect();
        let mut buf = std::io::Cursor::new(vec![]);
        {
            let mut enc = TiffEncoder::new(&mut buf).unwrap();
            let mut img = enc.new_image::<colortype::Gray32Float>(w, h).unwrap();
            img.encoder().write_tag(Tag::ModelPixelScaleTag, &[30.0f64, 30.0, 0.0][..]).unwrap();
            img.encoder().write_tag(Tag::ModelTiepointTag, &[0.0f64, 0.0, 0.0, 500_000.0, 5_200_000.0, 0.0][..]).unwrap();
            img.encoder().write_tag(Tag::GdalNodata, "-9999").unwrap();
            img.write_data(&data).unwrap();
        }
        let d = parse(&buf.into_inner(), "x.tif").unwrap();
        assert_eq!((d.nx, d.ny, d.dx, d.format), (8, 6, 30.0, "geotiff"));
        assert!(!d.geographic);
        // Pixel (0,0) centre at (500015, 5199985); the south-west pixel is the last row, first column = 200.
        assert!((d.x0 - 500_015.0).abs() < 1e-9 && (d.y0 - (5_200_000.0 - 5.5 * 30.0)).abs() < 1e-9);
        assert_eq!(d.z[0], 200.0);
        assert_eq!(d.z[7 + 5 * 8], 200.0 + 7.0 + 50.0);
        assert!(parse(b"II*\0garbage", "x.tif").is_err());
    }

    #[test]
    fn terrain_import_crops_resamples_and_gives_site_elevation() {
        // Plane rising 0.1 m per metre eastwards, in UTM 32 around Zuerich. Place the grid so the site is inside.
        let site = georef(47.3769, 8.5417);
        let u = to_utm(site.latitude, site.longitude, None);
        let dem = parse_asc(&asc_plane((u.easting - 105.0).round(), (u.northing - 105.0).round())).unwrap();
        let t = to_terrain(&dem, &site, &TerrainOptions { extent_m: 60.0, cell_m: Some(10.0), origin: None }).unwrap();
        assert_eq!((t.nx, t.ny, t.cell), (13, 13, 10.0));
        assert!(t.notes[0].contains("UTM"), "{:?}", t.notes);
        // Height at the origin is the site elevation; slope 0.1 eastwards.
        let at = |i: usize, j: usize| t.heights[j * t.nx + i];
        assert_eq!(at(6, 6), 0.0);
        assert!((at(8, 6) - 2.0).abs() < 0.05 && (at(2, 9) + 4.0).abs() < 0.05, "{} {}", at(8, 6), at(2, 9));
        let expected = 100.0 + 0.1 * (u.easting - (u.easting - 105.0).round());
        assert!((t.site_elevation - expected).abs() < 0.2, "{} vs {expected}", t.site_elevation);
        // A DEM far from the site is rejected; an explicit origin selects the place.
        let far = parse_asc(&asc_plane(100.0, 100.0)).unwrap();
        let centred = to_terrain(&far, &site, &TerrainOptions { extent_m: 50.0, cell_m: Some(10.0), origin: None }).unwrap();
        assert!(centred.notes[0].contains("DEM centre"));
        assert!(to_terrain(&far, &site, &TerrainOptions { extent_m: 50.0, cell_m: Some(10.0), origin: Some([5000.0, 5000.0]) }).is_err());
        let rotated = to_terrain(&dem, &Georef { true_north_deg: 90.0, ..site.clone() }, &TerrainOptions { extent_m: 60.0, cell_m: Some(10.0), origin: None }).unwrap();
        // With true north at scene +x... scene +y points to true west-ish: height rises along scene -y or +y by 0.1.
        assert!((rotated.heights[9 * 13 + 6].abs() - 3.0).abs() < 0.1);
    }

    #[test]
    fn geographic_dem_is_projected_on_the_site() {
        let site = georef(47.0, 8.0);
        let mut s = String::from("ncols 41\nnrows 41\nxllcorner 7.99\nyllcorner 46.99\ncellsize 0.0005\nNODATA_value -9999\n");
        for r in 0..41 { for _c in 0..41 { s += &format!("{} ", 500.0 + (40 - r) as f64 * 0.0005 * 111_195.0 * 0.2); } s += "\n"; }
        let d = parse_asc(&s).unwrap();
        assert!(d.geographic);
        let t = to_terrain(&d, &site, &TerrainOptions { extent_m: 400.0, cell_m: Some(20.0), origin: None }).unwrap();
        // 0.2 m rise per metre of northing.
        let north = t.heights[(t.ny - 1) * t.nx + t.nx / 2];
        assert!((north - 80.0).abs() < 2.0, "{north}");
    }

    #[test]
    fn a_synthetic_bowl_gives_the_analytic_horizon() {
        // Paraboloid bowl z = a r^2 out to a rim of radius R, flat plateau beyond. Along any ray the
        // elevation angle (z - eye) / d grows until the rim, so the horizon is the angle to the rim:
        // atan((a R^2 - drop(d) - z0 - eye) / d) with d the distance from the observer to the rim.
        let (n, cell, rim, rim_h) = (401usize, 10.0, 1500.0, 300.0);
        let a = rim_h / (rim * rim);
        let origin = [-2000.0, -2000.0];
        let h: Vec<f64> = (0..n * n).map(|k| {
            let (x, y) = (origin[0] + (k % n) as f64 * cell, origin[1] + (k / n) as f64 * cell);
            a * (x * x + y * y).min(rim * rim)
        }).collect();
        let grid = HeightGrid { origin, cell, nx: n, ny: n, heights: &h };
        let o = HorizonOptions { step_deg: 5.0, max_distance_m: 2500.0, eye_height_m: 1.5, refraction: 0.0 };
        let mut worst = 0.0f64;
        for observer in [[0.0, 0.0], [600.0, -250.0]] {
            let z0 = a * (observer[0] * observer[0] + observer[1] * observer[1]);
            for p in horizon_profile(&grid, observer, 0.0, &o).unwrap() {
                let (s, c) = p[0].to_radians().sin_cos();
                // Distance along (s, c) from the observer to the rim circle.
                let b = observer[0] * s + observer[1] * c;
                let d = -b + (b * b - (observer[0] * observer[0] + observer[1] * observer[1] - rim * rim)).sqrt();
                let drop = d * d / (2.0 * EARTH_RADIUS_M);
                let want = ((rim_h - drop - z0 - o.eye_height_m) / d).atan().to_degrees();
                worst = worst.max((p[1] - want).abs());
                assert!((p[1] - want).abs() < 0.5, "observer {observer:?} azimuth {}: {} vs {want}", p[0], p[1]);
            }
        }
        assert!(worst > 0.0 && worst < 0.5, "{worst}");
    }

    #[test]
    fn horizon_sees_a_ridge_and_the_earth_curves() {
        // Flat plain with a wall 1000 m to the east, 100 m high: elevation atan(99/1000).
        let (n, cell) = (201usize, 20.0);
        let origin = [-2000.0, -2000.0];
        let mut h = vec![0.0; n * n];
        for j in 0..n { for i in 0..n { let x = origin[0] + i as f64 * cell; if (1000.0..1040.0).contains(&x) { h[j * n + i] = 100.0; } } }
        let grid = HeightGrid { origin, cell, nx: n, ny: n, heights: &h };
        let hz = horizon_profile(&grid, [0.0, 0.0], 0.0, &HorizonOptions { step_deg: 2.0, max_distance_m: 1900.0, eye_height_m: 1.0, refraction: 0.0 }).unwrap();
        assert_eq!(hz.len(), 180);
        let east = hz.iter().find(|p| p[0] == 90.0).unwrap()[1];
        assert!((east - (99.0f64 / 1000.0).atan().to_degrees()).abs() < 0.6, "{east}");
        assert_eq!(hz.iter().find(|p| p[0] == 270.0).unwrap()[1], 0.0);
        assert_eq!(hz.iter().find(|p| p[0] == 0.0).unwrap()[1], 0.0);
        // A grid rotated by true north 90: the wall at scene +x is at compass 180.
        let hz = horizon_profile(&grid, [0.0, 0.0], 90.0, &HorizonOptions { step_deg: 2.0, ..Default::default() }).unwrap();
        assert!(hz.iter().find(|p| p[0] == 180.0).unwrap()[1] > 4.0 && hz.iter().find(|p| p[0] == 90.0).unwrap()[1] == 0.0);
        // Curvature: a 30 m rise 20 km away is hidden below the 31 m drop (d^2/2R) from a 1 m eye.
        let n2 = 1001usize;
        let far_h: Vec<f64> = (0..n2 * 3).map(|k| if k % n2 >= 990 { 30.0 } else { 0.0 }).collect();
        let strip = HeightGrid { origin: [0.0, -20.0], cell: 20.0, nx: n2, ny: 3, heights: &far_h };
        let flat = horizon_profile(&strip, [0.0, 0.0], 0.0, &HorizonOptions { step_deg: 5.0, max_distance_m: 20_000.0, eye_height_m: 1.0, refraction: 0.0 }).unwrap();
        assert_eq!(flat.iter().find(|p| p[0] == 90.0).unwrap()[1], 0.0, "curvature must hide the distant 30 m rise");
        let strip2: Vec<f64> = far_h.iter().map(|v| if *v > 0.0 { 60.0 } else { 0.0 }).collect();
        let strip = HeightGrid { origin: [0.0, -20.0], cell: 20.0, nx: n2, ny: 3, heights: &strip2 };
        let seen = horizon_profile(&strip, [0.0, 0.0], 0.0, &HorizonOptions { step_deg: 5.0, max_distance_m: 20_000.0, eye_height_m: 1.0, refraction: 0.0 }).unwrap();
        let e = seen.iter().find(|p| p[0] == 90.0).unwrap()[1];
        assert!((e - ((60.0 - 19_800.0f64.powi(2) / (2.0 * EARTH_RADIUS_M) - 1.0) / 19_800.0).atan().to_degrees()).abs() < 0.01, "{e}");
        assert!(horizon_profile(&grid, [0.0, 0.0], 0.0, &HorizonOptions { step_deg: 0.1, ..Default::default() }).is_err());
        assert!(horizon_profile(&grid, [1e6, 0.0], 0.0, &HorizonOptions::default()).is_err());
    }
}
