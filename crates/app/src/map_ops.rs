// SPDX-License-Identifier: GPL-3.0-or-later
//! Map tile providers and offline map backgrounds (SITE-018, SITE-019).
//!
//! The user supplies the providers: XYZ (`{z}/{x}/{y}`) or WMTS REST (`{TileMatrix}/{TileCol}/{TileRow}`)
//! URL templates, each with an attribution text and a maximum zoom. Nothing is preconfigured; the
//! OpenStreetMap standard layer is only an optional preset the user may add. Tiles are never
//! fetched implicitly: [`fetch_tiles`] is the only function that reads from a provider, it needs an
//! explicit consent flag for `http(s)` templates, and it is capped per call (the OSM tile usage
//! policy forbids bulk downloads). [`render`] composes a PNG for a bounding box from the local
//! cache only and reports tiles that are missing. `file://` templates read a local tile set and
//! need no consent.
//!
//! Terms: the provider's attribution and terms note are stored with the provider and returned
//! with every render; the user is responsible for complying with the provider's terms.
use crate::{e, AppError, Result};
use base64::{engine::general_purpose::STANDARD, Engine};
use image::{DynamicImage, ImageFormat, Rgba, RgbaImage};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

const TILE: u32 = 256;
/// Most tiles one fetch call may request.
pub const MAX_FETCH_TILES: usize = 64;
const MAX_TILE_BYTES: u64 = 4 * 1024 * 1024;
const MAX_OUTPUT_PX: u32 = 1536;
const MISSING: Rgba<u8> = Rgba([200, 200, 200, 255]);

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MapProvider {
    pub id: String,
    pub name: String,
    /// `https://…/{z}/{x}/{y}.png`; WMTS REST names `{TileMatrix}/{TileCol}/{TileRow}` are accepted;
    /// `{-y}` is the TMS row. `file://` reads a local tile set.
    pub url_template: String,
    /// Shown wherever the map is shown (required).
    pub attribution: String,
    #[serde(default = "default_max_zoom")]
    pub max_zoom: u8,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub min_zoom: u8,
    /// Where the provider's terms can be read.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub terms_url: String,
    /// The user's record of the terms that apply (licence, usage policy).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub terms_note: String,
}
fn default_max_zoom() -> u8 { 19 }
fn is_zero(v: &u8) -> bool { *v == 0 }

/// The optional OpenStreetMap standard tile layer. Not added unless the user asks for it.
pub fn osm_preset() -> MapProvider {
    MapProvider {
        id: "osm-standard".into(),
        name: "OpenStreetMap standard".into(),
        url_template: "https://tile.openstreetmap.org/{z}/{x}/{y}.png".into(),
        attribution: "© OpenStreetMap contributors (ODbL 1.0, https://www.openstreetmap.org/copyright)".into(),
        max_zoom: 19,
        min_zoom: 0,
        terms_url: "https://operations.osmfoundation.org/policies/tiles/".into(),
        terms_note: "OpenStreetMap tile usage policy: you must comply with it. No bulk downloading or prefetching, identify the application, cache tiles, show attribution. The public servers carry no service guarantee.".into(),
    }
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct Store { #[serde(default)] providers: Vec<MapProvider> }

pub fn default_store() -> PathBuf { crate::projects_ops::config_dir().join("map_providers.json") }
pub fn default_cache() -> PathBuf { crate::projects_ops::config_dir().join("map_tiles") }

fn bad(m: impl std::fmt::Display) -> AppError { e("INVALID_ARGUMENT", m) }

fn load(store: &Path) -> Result<Store> {
    match std::fs::read_to_string(store) {
        Ok(t) => serde_json::from_str(&t).map_err(|x| e("MAP_PROVIDERS", format!("{}: {x}", store.display()))),
        Err(x) if x.kind() == std::io::ErrorKind::NotFound => Ok(Store::default()),
        Err(x) => Err(e("MAP_PROVIDERS", format!("{}: {x}", store.display()))),
    }
}

fn save(store: &Path, s: &Store) -> Result<()> {
    if let Some(d) = store.parent() { std::fs::create_dir_all(d).map_err(|x| e("MAP_PROVIDERS", x))?; }
    let tmp = store.with_extension("json.tmp");
    std::fs::write(&tmp, serde_json::to_vec_pretty(s).map_err(|x| e("MAP_PROVIDERS", x))?).map_err(|x| e("MAP_PROVIDERS", x))?;
    std::fs::rename(&tmp, store).map_err(|x| e("MAP_PROVIDERS", x))
}

fn valid_id(id: &str) -> bool { !id.is_empty() && id.len() <= 48 && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') }

fn validate(p: &MapProvider) -> Result<()> {
    if !valid_id(&p.id) { return Err(bad("provider id must be 1-48 characters of letters, digits, '-' or '_'")); }
    if p.name.trim().is_empty() { return Err(bad("provider name is required")); }
    if p.attribution.trim().is_empty() { return Err(bad("an attribution text is required (it is shown with every map)")); }
    let t = &p.url_template;
    if !["https://", "http://", "file://"].iter().any(|s| t.starts_with(s)) { return Err(bad("url_template must start with https://, http:// or file://")); }
    let has = |names: &[&str]| names.iter().any(|n| t.contains(&format!("{{{n}}}")));
    if !has(&["z", "TileMatrix"]) || !has(&["x", "TileCol"]) || !has(&["y", "-y", "TileRow"]) {
        return Err(bad("url_template needs {z}/{x}/{y} (or {TileMatrix}/{TileCol}/{TileRow})"));
    }
    if p.max_zoom > 24 || p.min_zoom > p.max_zoom { return Err(bad("zoom range must satisfy min_zoom <= max_zoom <= 24")); }
    Ok(())
}

/// Providers the user has added, plus the presets that can be added.
pub fn list(store: &Path) -> Result<Value> {
    let s = load(store)?;
    Ok(json!({"providers": s.providers, "presets": [osm_preset()], "store": store,
        "note": "Nothing is fetched until you call map_tile_fetch with confirm_network. You must comply with each provider's terms."}))
}

/// Add or replace a provider (`preset: "osm"` adds the OpenStreetMap standard layer).
pub fn set(store: &Path, params: &Value) -> Result<Value> {
    let provider: MapProvider = match params.get("preset").and_then(Value::as_str) {
        Some("osm") => osm_preset(),
        Some(other) => return Err(bad(format!("unknown preset '{other}' (available: osm)"))),
        None => serde_json::from_value(params.get("provider").cloned().ok_or_else(|| bad("give 'provider' or 'preset'"))?).map_err(|x| bad(format!("provider: {x}")))?,
    };
    validate(&provider)?;
    let mut s = load(store)?;
    s.providers.retain(|p| p.id != provider.id);
    s.providers.push(provider);
    s.providers.sort_by(|a, b| a.id.cmp(&b.id));
    save(store, &s)?;
    list(store)
}

pub fn remove(store: &Path, id: &str) -> Result<Value> {
    let mut s = load(store)?;
    let n = s.providers.len();
    s.providers.retain(|p| p.id != id);
    if s.providers.len() == n { return Err(e("NOT_FOUND", format!("no map provider '{id}'"))); }
    save(store, &s)?;
    list(store)
}

fn provider(store: &Path, id: &str) -> Result<MapProvider> {
    load(store)?.providers.into_iter().find(|p| p.id == id).ok_or_else(|| e("NOT_FOUND", format!("no map provider '{id}'; add it with map_provider_set")))
}

#[derive(Debug, Clone, Copy)]
pub struct Bbox { pub west: f64, pub south: f64, pub east: f64, pub north: f64 }

impl Bbox {
    pub fn from_params(p: &Value) -> Result<Self> {
        let g = |k: &str| p.get("bbox").and_then(|b| b.get(k)).and_then(Value::as_f64).ok_or_else(|| bad(format!("bbox.{k} (degrees) is required")));
        let b = Bbox { west: g("west")?, south: g("south")?, east: g("east")?, north: g("north")? };
        if !(b.south < b.north && b.west < b.east) { return Err(bad("bbox needs south < north and west < east")); }
        if b.south < -85.05 || b.north > 85.05 || b.west < -180.0 || b.east > 180.0 { return Err(bad("bbox outside the Web Mercator range (lat ±85.05, lon ±180)")); }
        Ok(b)
    }
}

fn world_px(lat: f64, lon: f64, z: u8) -> (f64, f64) {
    let size = f64::from(TILE) * 2f64.powi(i32::from(z));
    let x = (lon + 180.0) / 360.0 * size;
    let y = (1.0 - lat.to_radians().tan().asinh() / std::f64::consts::PI) / 2.0 * size;
    (x, y)
}

/// Pixel rectangle `(x0, y0, x1, y1)` of the bbox in world pixels at zoom `z`.
fn px_rect(b: &Bbox, z: u8) -> (i64, i64, i64, i64) {
    let (xw, yn) = world_px(b.north, b.west, z);
    let (xe, ys) = world_px(b.south, b.east, z);
    let (x0, y0) = (xw.floor() as i64, yn.floor() as i64);
    (x0, y0, (xe.ceil() as i64).max(x0 + 1), (ys.ceil() as i64).max(y0 + 1))
}

/// Tile index ranges `(tx0, ty0, tx1, ty1)` inclusive.
fn tile_range(b: &Bbox, z: u8) -> (i64, i64, i64, i64) {
    let (x0, y0, x1, y1) = px_rect(b, z);
    let max = (1i64 << z) - 1;
    let t = i64::from(TILE);
    ((x0 / t).clamp(0, max), (y0 / t).clamp(0, max), ((x1 - 1) / t).clamp(0, max), ((y1 - 1) / t).clamp(0, max))
}

fn tile_count(b: &Bbox, z: u8) -> usize {
    let (a, c, d, f) = tile_range(b, z);
    ((d - a + 1) * (f - c + 1)) as usize
}

fn tile_url(p: &MapProvider, z: u8, x: i64, y: i64) -> String {
    let tms = (1i64 << z) - 1 - y;
    p.url_template.replace("{z}", &z.to_string()).replace("{TileMatrix}", &z.to_string())
        .replace("{x}", &x.to_string()).replace("{TileCol}", &x.to_string())
        .replace("{-y}", &tms.to_string()).replace("{y}", &y.to_string()).replace("{TileRow}", &y.to_string())
}

fn cache_file(cache: &Path, p: &MapProvider, z: u8, x: i64, y: i64) -> PathBuf {
    cache.join(&p.id).join(z.to_string()).join(x.to_string()).join(format!("{y}.tile"))
}

fn file_path(url: &str) -> PathBuf {
    let rest = url.strip_prefix("file://").unwrap_or(url);
    // file:///C:/tiles -> C:/tiles
    let b = rest.as_bytes();
    if b.len() > 2 && b[0] == b'/' && b[2] == b':' { PathBuf::from(&rest[1..]) } else { PathBuf::from(rest) }
}

fn download(url: &str) -> Result<Vec<u8>> {
    use std::io::Read;
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(std::time::Duration::from_secs(30)))
        .user_agent(concat!("SolarCraft/", env!("CARGO_PKG_VERSION"), " (+https://github.com/AA-EION/SolarCraft)"))
        .http_status_as_error(false)
        .build().into();
    let mut resp = agent.get(url).call().map_err(|x| e("MAP_FETCH", format!("{url}: {x}")))?;
    if resp.status().as_u16() != 200 { return Err(e("MAP_FETCH", format!("{url}: HTTP {}", resp.status().as_u16()))); }
    let mut bytes = vec![];
    resp.body_mut().as_reader().take(MAX_TILE_BYTES + 1).read_to_end(&mut bytes).map_err(|x| e("MAP_FETCH", format!("{url}: {x}")))?;
    if bytes.len() as u64 > MAX_TILE_BYTES { return Err(e("MAP_FETCH", format!("{url}: tile larger than 4 MiB"))); }
    Ok(bytes)
}

fn check_zoom(p: &MapProvider, z: u8) -> Result<()> {
    if z < p.min_zoom || z > p.max_zoom { return Err(bad(format!("zoom {z} is outside the provider's range {}..={}", p.min_zoom, p.max_zoom))); }
    Ok(())
}

/// Download (or, for `file://`, copy) the tiles covering `bbox` at `zoom` into the local cache.
/// This is the only call that contacts a provider. `confirm_network` is required for http(s).
pub fn fetch_tiles(store: &Path, cache: &Path, params: &Value) -> Result<Value> {
    let p = provider(store, params.get("provider").and_then(Value::as_str).ok_or_else(|| bad("'provider' (id) is required"))?)?;
    let b = Bbox::from_params(params)?;
    let z = params.get("zoom").and_then(Value::as_u64).filter(|z| *z <= 24).ok_or_else(|| bad("'zoom' (0-24) is required"))? as u8;
    check_zoom(&p, z)?;
    let local = p.url_template.starts_with("file://");
    if !local && params.get("confirm_network").and_then(Value::as_bool) != Some(true) {
        return Err(e("CONSENT_REQUIRED", format!("confirm_network must be true: requests map tiles for this area from {}. You must comply with the provider's terms ({}).",
            p.url_template.split('/').nth(2).unwrap_or(""), if p.terms_url.is_empty() { "see the provider" } else { &p.terms_url })));
    }
    let n = tile_count(&b, z);
    if n > MAX_FETCH_TILES { return Err(bad(format!("{n} tiles needed; at most {MAX_FETCH_TILES} per request (no bulk downloads). Use a smaller area or lower zoom."))); }
    let (tx0, ty0, tx1, ty1) = tile_range(&b, z);
    let (mut fetched, mut cached) = (0, 0);
    for ty in ty0..=ty1 {
        for tx in tx0..=tx1 {
            let dest = cache_file(cache, &p, z, tx, ty);
            if dest.is_file() { cached += 1; continue; }
            let url = tile_url(&p, z, tx, ty);
            let bytes = if local {
                std::fs::read(file_path(&url)).map_err(|x| e("MAP_FETCH", format!("{url}: {x}")))?
            } else { download(&url)? };
            if image::load_from_memory(&bytes).is_err() { return Err(e("MAP_FETCH", format!("{url}: not a PNG or JPEG image"))); }
            if let Some(d) = dest.parent() { std::fs::create_dir_all(d).map_err(|x| e("MAP_CACHE", x))?; }
            std::fs::write(&dest, &bytes).map_err(|x| e("MAP_CACHE", x))?;
            fetched += 1;
        }
    }
    Ok(json!({"provider": p.id, "zoom": z, "tiles": n, "fetched": fetched, "already_cached": cached, "attribution": p.attribution, "terms_url": p.terms_url}))
}

/// Compose a PNG of `bbox` from cached tiles only (never touches the network). Without an explicit
/// `zoom` the highest zoom whose image fits `max_px` (default 1024, at most 1536) is used. Missing
/// tiles are drawn grey and counted. The attribution must be shown with the picture.
pub fn render(store: &Path, cache: &Path, params: &Value) -> Result<Value> {
    let p = provider(store, params.get("provider").and_then(Value::as_str).ok_or_else(|| bad("'provider' (id) is required"))?)?;
    let b = Bbox::from_params(params)?;
    let max_px = params.get("max_px").and_then(Value::as_u64).map_or(1024, |v| (v as u32).clamp(64, MAX_OUTPUT_PX));
    let z = match params.get("zoom").and_then(Value::as_u64) {
        Some(z) if z <= 24 => { check_zoom(&p, z as u8)?; z as u8 }
        Some(_) => return Err(bad("'zoom' must be 0-24")),
        None => (p.min_zoom..=p.max_zoom).rev().find(|z| { let (x0, y0, x1, y1) = px_rect(&b, *z); (x1 - x0) as u32 <= max_px && (y1 - y0) as u32 <= max_px })
            .ok_or_else(|| bad("the area is too small or too large for the provider's zoom range at this max_px"))?,
    };
    let (x0, y0, x1, y1) = px_rect(&b, z);
    let (w, h) = ((x1 - x0) as u32, (y1 - y0) as u32);
    if w > MAX_OUTPUT_PX || h > MAX_OUTPUT_PX { return Err(bad(format!("image would be {w}x{h} px (limit {MAX_OUTPUT_PX}); lower the zoom or shrink the area"))); }
    let (tx0, ty0, tx1, ty1) = tile_range(&b, z);
    let mut canvas = RgbaImage::from_pixel(((tx1 - tx0 + 1) as u32) * TILE, ((ty1 - ty0 + 1) as u32) * TILE, MISSING);
    let mut missing = 0;
    for ty in ty0..=ty1 {
        for tx in tx0..=tx1 {
            let img = std::fs::read(cache_file(cache, &p, z, tx, ty)).ok().and_then(|bytes| image::load_from_memory(&bytes).ok());
            match img {
                Some(i) => image::imageops::replace(&mut canvas, &i.to_rgba8(), (tx - tx0) * i64::from(TILE), (ty - ty0) * i64::from(TILE)),
                None => missing += 1,
            }
        }
    }
    let cropped = image::imageops::crop_imm(&canvas, (x0 - tx0 * i64::from(TILE)) as u32, (y0 - ty0 * i64::from(TILE)) as u32, w, h).to_image();
    let mut png = vec![];
    DynamicImage::ImageRgba8(cropped).write_to(&mut std::io::Cursor::new(&mut png), ImageFormat::Png).map_err(|x| e("MAP_RENDER", x))?;
    let mut out = json!({"provider": p.id, "zoom": z, "width": w, "height": h, "tiles": (tx1 - tx0 + 1) * (ty1 - ty0 + 1), "missing_tiles": missing,
        "bbox": {"west": b.west, "south": b.south, "east": b.east, "north": b.north},
        "attribution": p.attribution, "attribution_required": true, "terms_url": p.terms_url,
        "meters_per_pixel": 40_075_016.686 * ((b.north + b.south) / 2.0).to_radians().cos() / (f64::from(TILE) * 2f64.powi(i32::from(z)))});
    if missing > 0 { out["warning"] = json!(format!("{missing} tile(s) are not in the local cache (drawn grey); call map_tile_fetch to download them.")); }
    if let Some(file) = params.get("out").and_then(Value::as_str) {
        std::fs::write(file, &png).map_err(|x| e("MAP_RENDER", format!("{file}: {x}")))?;
        out["file"] = json!(file);
    } else { out["png_base64"] = json!(STANDARD.encode(&png)); }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("sc-map-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    /// A fake local tile set: tile (z,x,y) is a solid colour derived from x and y.
    fn fake_tiles(dir: &Path, z: u8) {
        for x in 0..(1i64 << z) {
            for y in 0..(1i64 << z) {
                let img = RgbaImage::from_pixel(TILE, TILE, Rgba([(x * 40) as u8, (y * 40) as u8, 100, 255]));
                let f = dir.join(z.to_string()).join(x.to_string()).join(format!("{y}.png"));
                std::fs::create_dir_all(f.parent().unwrap()).unwrap();
                img.save(&f).unwrap();
            }
        }
    }

    fn local_provider(dir: &Path) -> Value {
        json!({"id": "fake", "name": "Fake", "url_template": format!("file://{}/{{z}}/{{x}}/{{y}}.png", dir.display()), "attribution": "© Test data", "max_zoom": 3, "terms_note": "test"})
    }

    #[test]
    fn provider_store_validates_and_osm_is_optional() {
        let d = tmp("store");
        let store = d.join("p.json");
        assert_eq!(list(&store).unwrap()["providers"].as_array().unwrap().len(), 0, "nothing is preconfigured");
        assert!(set(&store, &json!({"provider": {"id": "a", "name": "A", "url_template": "https://x/{z}/{x}.png", "attribution": "x"}})).is_err());
        assert!(set(&store, &json!({"provider": {"id": "a", "name": "A", "url_template": "https://x/{z}/{x}/{y}.png", "attribution": " "}})).is_err());
        assert!(set(&store, &json!({"provider": {"id": "a b", "name": "A", "url_template": "https://x/{z}/{x}/{y}.png", "attribution": "x"}})).is_err());
        assert!(set(&store, &json!({"provider": {"id": "a", "name": "A", "url_template": "ftp://x/{z}/{x}/{y}.png", "attribution": "x"}})).is_err());
        set(&store, &json!({"provider": {"id": "wmts", "name": "W", "url_template": "https://x/{TileMatrix}/{TileCol}/{TileRow}.jpg", "attribution": "© W", "max_zoom": 18}})).unwrap();
        let r = set(&store, &json!({"preset": "osm"})).unwrap();
        let osm = r["providers"].as_array().unwrap().iter().find(|p| p["id"] == "osm-standard").unwrap();
        assert!(osm["attribution"].as_str().unwrap().contains("OpenStreetMap contributors"));
        assert!(osm["terms_note"].as_str().unwrap().contains("comply"));
        assert_eq!(remove(&store, "wmts").unwrap()["providers"].as_array().unwrap().len(), 1);
        assert!(remove(&store, "wmts").is_err());
    }

    #[test]
    fn network_providers_need_consent_and_fetch_is_capped() {
        let d = tmp("consent");
        let store = d.join("p.json");
        set(&store, &json!({"preset": "osm"})).unwrap();
        let params = json!({"provider": "osm-standard", "zoom": 10, "bbox": {"west": 10.0, "south": 50.0, "east": 10.01, "north": 50.01}});
        assert_eq!(fetch_tiles(&store, &d.join("c"), &params).unwrap_err().code, "CONSENT_REQUIRED");
        assert!(!d.join("c").exists(), "nothing cached without consent");
        let big = json!({"provider": "osm-standard", "zoom": 15, "confirm_network": true, "bbox": {"west": 10.0, "south": 50.0, "east": 11.0, "north": 51.0}});
        assert!(fetch_tiles(&store, &d.join("c"), &big).unwrap_err().message.contains("per request"));
    }

    #[test]
    fn fake_tile_set_fetch_cache_and_render() {
        let d = tmp("render");
        let (src, cache, store) = (d.join("src"), d.join("cache"), d.join("p.json"));
        fake_tiles(&src, 2);
        set(&store, &json!({"provider": local_provider(&src)})).unwrap();
        // Zoom 2 has 4x4 tiles; take the tile columns 1..=2 and rows 1..=1 (lat just north of the equator is row 1).
        let bbox = json!({"west": -80.0, "south": 10.0, "east": 20.0, "north": 40.0});
        let params = json!({"provider": "fake", "zoom": 2, "bbox": bbox});
        let before = render(&store, &cache, &params).unwrap();
        assert_eq!(before["missing_tiles"], before["tiles"], "render never fetches");
        let f = fetch_tiles(&store, &cache, &params).unwrap();
        assert_eq!(f["fetched"], f["tiles"]);
        assert_eq!(fetch_tiles(&store, &cache, &params).unwrap()["fetched"], 0, "second call uses the cache");
        let r = render(&store, &cache, &params).unwrap();
        assert_eq!(r["missing_tiles"], 0);
        assert_eq!(r["attribution"], "© Test data");
        let img = image::load_from_memory(&STANDARD.decode(r["png_base64"].as_str().unwrap()).unwrap()).unwrap().to_rgba8();
        assert_eq!((img.width(), img.height()), (r["width"].as_u64().unwrap() as u32, r["height"].as_u64().unwrap() as u32));
        // Pixel width of 100 degrees at zoom 2 (1024 px world) = 284.4 -> 285 px; 30 degrees of latitude is ~ 90 px.
        assert!((284..=286).contains(&img.width()), "{}", img.width());
        // West edge -80 deg is in tile column 1 (-90..0): red 40.
        let top_left = img.get_pixel(0, 0);
        assert_eq!((top_left[0], top_left[2]), (40, 100));
        // East edge 20 deg is in tile column 2 (0..90 -> column 2): red 80.
        assert_eq!(img.get_pixel(img.width() - 1, 0)[0], 80);
        // Tile row: lat 40 is north of the equator -> row 1 (green 40), the south edge 10 deg is also row 1.
        assert_eq!(top_left[1], 40);
        assert_eq!(img.get_pixel(0, img.height() - 1)[1], 40);
    }

    #[test]
    fn missing_tiles_are_grey_and_auto_zoom_respects_provider_max() {
        let d = tmp("auto");
        let (src, cache, store) = (d.join("src"), d.join("cache"), d.join("p.json"));
        fake_tiles(&src, 1);
        set(&store, &json!({"provider": local_provider(&src)})).unwrap();
        let params = json!({"provider": "fake", "bbox": {"west": -10.0, "south": -5.0, "east": 10.0, "north": 5.0}, "max_px": 600});
        let out = d.join("m.png");
        let mut p2 = params.clone();
        p2["out"] = json!(out.display().to_string());
        let r = render(&store, &cache, &p2).unwrap();
        assert_eq!(r["zoom"], 3, "highest zoom allowed by the provider");
        assert!(r["missing_tiles"].as_u64().unwrap() > 0 && r["warning"].is_string());
        let img = image::open(&out).unwrap().to_rgba8();
        assert_eq!(*img.get_pixel(1, 1), MISSING);
        assert!(render(&store, &cache, &json!({"provider": "fake", "zoom": 5, "bbox": params["bbox"]})).is_err());
        assert!(Bbox::from_params(&json!({"bbox": {"west": 5.0, "south": 1.0, "east": 4.0, "north": 2.0}})).is_err());
    }

    #[test]
    fn mercator_tile_math() {
        // The tile just south-east of 0,0 at zoom 1 is (1,1); Greenwich, 51.48 N at zoom 10 is x=512, y=340.
        assert_eq!(tile_range(&Bbox { west: 0.001, south: -0.001, east: 0.002, north: 0.0 }, 1), (1, 1, 1, 1));
        let g = tile_range(&Bbox { west: 0.0001, south: 51.4779, east: 0.0002, north: 51.4780 }, 10);
        assert_eq!((g.0, g.1), (512, 340));
        assert_eq!(tile_url(&MapProvider { url_template: "https://t/{z}/{x}/{-y}".into(), ..osm_preset() }, 3, 2, 1), "https://t/3/2/6");
    }
}
