// SPDX-License-Identifier: GPL-3.0-or-later
//! OpenStreetMap XML import (SITE-019): building footprints from a local `.osm` file (no network).
//!
//! * Closed ways with a `building` tag (not `no`) and multipolygon relations with one closed outer way
//!   become [`Kind::Building`] objects `osm-way-<id>` / `osm-rel-<id>`; inner rings are not cut out.
//! * Height: `height` (m, or with a unit: m, ft, `'`), else `building:levels` x 3 m (+ `roof:levels` are
//!   ignored), else a default of 6 m. For pitched roofs the eave height is the height minus the roof rise.
//!   `min_height` (or `building:min_level` x 3 m) sets the base elevation.
//! * Roof: `roof:shape` flat, skillion (shed; downslope `roof:direction`, default south), gabled (rectangle
//!   footprints, ridge along the longer side unless `roof:orientation=across`), hipped and pyramidal
//!   (rectangles); everything else becomes a flat roof and is reported. Pitch: `roof:angle`, else from
//!   `roof:height`, else 30 degrees.
//! * Placement: latitude/longitude are projected on the tangent plane at `options.origin`
//!   (`{latitude, longitude, true_north_deg?}`, supplied from the project by the application), else at the
//!   centre of the file's buildings, which becomes the scene georeference of the import.
use super::{Fidelity, Format, Imported};
use crate::geo::to_local;
use crate::{Georef, Kind, Object, Roof, Source, P2};
use roxmltree::Document;
use serde_json::Value;
use std::collections::{BTreeMap, HashMap};

/// A length tag in metres: `12`, `12.5 m`, `40 ft`, `40'`.
pub fn parse_length(v: &str) -> Option<f64> {
    let v = v.trim().to_ascii_lowercase().replace(',', ".");
    let (num, unit): (String, String) = (v.chars().take_while(|c| c.is_ascii_digit() || *c == '.' || *c == '-').collect(), v.chars().skip_while(|c| c.is_ascii_digit() || *c == '.' || *c == '-').collect());
    let x: f64 = num.parse().ok()?;
    let x = match unit.trim() { "" | "m" => x, "ft" | "'" | "feet" => x * 0.3048, "cm" => x / 100.0, "km" => x * 1000.0, _ => return None };
    (x.is_finite() && x >= 0.0).then_some(x)
}

fn compass(v: &str) -> Option<f64> {
    if let Ok(d) = v.trim().parse::<f64>() { return Some(d.rem_euclid(360.0)); }
    let names = ["N", "NNE", "NE", "ENE", "E", "ESE", "SE", "SSE", "S", "SSW", "SW", "WSW", "W", "WNW", "NW", "NNW"];
    names.iter().position(|n| n.eq_ignore_ascii_case(v.trim())).map(|i| i as f64 * 22.5)
}

struct Way { id: String, nodes: Vec<String>, tags: BTreeMap<String, String> }

fn tags_of(n: roxmltree::Node) -> BTreeMap<String, String> {
    n.children().filter(|c| c.has_tag_name("tag")).filter_map(|t| Some((t.attribute("k")?.to_string(), t.attribute("v")?.to_string()))).collect()
}

fn is_building(tags: &BTreeMap<String, String>) -> bool { tags.get("building").is_some_and(|v| v != "no") }

fn roof_for(tags: &BTreeMap<String, String>, fp: &[P2], eave_total: f64, fid: &mut Fidelity, id: &str) -> (Roof, f64) {
    let shape = tags.get("roof:shape").map_or("flat", String::as_str);
    let rect = crate::is_rectangle(fp);
    let half_short = if fp.len() == 4 {
        let side = |a: P2, b: P2| (a[0] - b[0]).hypot(a[1] - b[1]);
        side(fp[0], fp[1]).min(side(fp[1], fp[2])) / 2.0
    } else { 0.0 };
    let roof_h = tags.get("roof:height").and_then(|v| parse_length(v));
    let pitch_from = |run: f64, fid: &mut Fidelity| -> f64 {
        if let Some(a) = tags.get("roof:angle").and_then(|v| v.trim().parse::<f64>().ok()).filter(|a| (0.0..=75.0).contains(a)) { return a; }
        if let (Some(h), true) = (roof_h, run > 0.1) { return (h / run).atan().to_degrees().clamp(1.0, 75.0); }
        fid.note(format!("{id}: no roof angle or roof height; 30 degrees assumed"));
        30.0
    };
    let eave_for = |pitch: f64, run: f64| -> f64 {
        let rise = roof_h.unwrap_or_else(|| run * pitch.to_radians().tan());
        if eave_total - rise >= 2.0 { eave_total - rise } else { eave_total }
    };
    match shape {
        "flat" | "" => (Roof::Flat, eave_total),
        "skillion" | "shed" | "mono-pitched" => {
            let facing = tags.get("roof:direction").and_then(|v| compass(v)).unwrap_or(180.0);
            let (xs, ys): (Vec<f64>, Vec<f64>) = (fp.iter().map(|p| p[0]).collect(), fp.iter().map(|p| p[1]).collect());
            let extent = (xs.iter().cloned().fold(f64::MIN, f64::max) - xs.iter().cloned().fold(f64::MAX, f64::min)).min(ys.iter().cloned().fold(f64::MIN, f64::max) - ys.iter().cloned().fold(f64::MAX, f64::min));
            let pitch = pitch_from(extent, fid);
            if !tags.contains_key("roof:direction") { fid.note(format!("{id}: skillion roof without roof:direction; slopes down to the south")); }
            (Roof::Shed { pitch_deg: pitch, facing_deg: facing }, eave_for(pitch, extent))
        }
        "gabled" | "hipped" | "pyramidal" if rect => {
            let pitch = pitch_from(half_short, fid);
            let eave = eave_for(pitch, half_short);
            if shape == "gabled" { (Roof::Gable { pitch_deg: pitch }, eave) } else { (Roof::Hip { pitch_deg: pitch }, eave) }
        }
        other => {
            fid.note(format!("{id}: roof:shape '{other}' (or a non-rectangular footprint) became a flat roof"));
            (Roof::Flat, eave_total)
        }
    }
}

/// Rotate a rectangle footprint so that edge 0 is its longer side (gable ridge along the long side).
fn ridge_along(fp: Vec<P2>, tags: &BTreeMap<String, String>) -> Vec<P2> {
    if fp.len() != 4 { return fp; }
    let side = |a: P2, b: P2| (a[0] - b[0]).hypot(a[1] - b[1]);
    let first_is_long = side(fp[0], fp[1]) >= side(fp[1], fp[2]);
    let want_long = tags.get("roof:orientation").is_none_or(|v| v != "across");
    if first_is_long == want_long { fp } else { vec![fp[1], fp[2], fp[3], fp[0]] }
}

pub fn import(bytes: &[u8], name: &str, options: &Value) -> Result<Imported, String> {
    let text = std::str::from_utf8(bytes).map_err(|_| "the OSM file is not UTF-8 XML")?;
    let doc = Document::parse_with_options(text, roxmltree::ParsingOptions { allow_dtd: true, ..Default::default() }).map_err(|e| format!("OSM XML: {e}"))?;
    let root = doc.root_element();
    if root.tag_name().name() != "osm" { return Err("not an OpenStreetMap XML file (root element is not <osm>); export .osm XML, not .pbf".into()); }
    let mut nodes: HashMap<&str, (f64, f64)> = HashMap::new();
    let mut ways: Vec<Way> = vec![];
    let mut way_index: HashMap<String, usize> = HashMap::new();
    let mut relations = vec![];
    for n in root.children().filter(roxmltree::Node::is_element) {
        match n.tag_name().name() {
            "node" => if let (Some(id), Some(lat), Some(lon)) = (n.attribute("id"), n.attribute("lat").and_then(|v| v.parse().ok()), n.attribute("lon").and_then(|v| v.parse().ok())) { nodes.insert(id, (lat, lon)); },
            "way" => {
                let id = n.attribute("id").unwrap_or("0").to_string();
                way_index.insert(id.clone(), ways.len());
                ways.push(Way { id, nodes: n.children().filter(|c| c.has_tag_name("nd")).filter_map(|c| c.attribute("ref").map(String::from)).collect(), tags: tags_of(n) });
            }
            "relation" => relations.push(n),
            _ => {}
        }
    }
    let mut fid = Fidelity::new_for(Format::Osm);
    let mut skipped: BTreeMap<&str, usize> = BTreeMap::new();
    // (object id, external id, ring of (lat, lon), tags)
    let mut found: Vec<(String, String, Vec<(f64, f64)>, BTreeMap<String, String>)> = vec![];
    let ring_of = |w: &Way| -> Option<Vec<(f64, f64)>> {
        if w.nodes.len() < 4 || w.nodes.first() != w.nodes.last() { return None; }
        w.nodes[..w.nodes.len() - 1].iter().map(|r| nodes.get(r.as_str()).copied()).collect()
    };
    for w in ways.iter().filter(|w| is_building(&w.tags)) {
        match ring_of(w) {
            Some(r) => found.push((format!("osm-way-{}", w.id), format!("way/{}", w.id), r, w.tags.clone())),
            None => *skipped.entry("ways that are open or reference missing nodes").or_default() += 1,
        }
    }
    for r in relations {
        let tags = tags_of(r);
        if tags.get("type").map(String::as_str) != Some("multipolygon") || !is_building(&tags) { continue; }
        let members = |role: &str| -> Vec<&Way> { r.children().filter(|c| c.has_tag_name("member") && c.attribute("type") == Some("way") && c.attribute("role") == Some(role))
            .filter_map(|c| c.attribute("ref").and_then(|id| way_index.get(id)).map(|i| &ways[*i])).collect() };
        let (outer, inner) = (members("outer"), members("inner"));
        let ring = if outer.len() == 1 { ring_of(outer[0]) } else { None };
        match ring {
            Some(ring) => {
                if !inner.is_empty() { fid.lost("inner rings (courtyards) of multipolygon buildings are not cut out"); }
                let mut tags = tags;
                for (k, v) in &outer[0].tags { tags.entry(k.clone()).or_insert_with(|| v.clone()); }
                let id = r.attribute("id").unwrap_or("0");
                found.push((format!("osm-rel-{id}"), format!("relation/{id}"), ring, tags));
            }
            None => *skipped.entry("multipolygon buildings with several or open outer ways").or_default() += 1,
        }
    }
    let parts = ways.iter().filter(|w| w.tags.contains_key("building:part") && !is_building(&w.tags)).count();
    if parts > 0 { fid.lost(format!("{parts} x building:part ways (use the outline building)")); }
    for (k, n) in skipped { fid.lost(format!("{n} x {k}")); }
    if found.is_empty() { return Err("no building footprints (ways tagged building=*) found in the file".into()); }
    // Origin.
    let opt_origin = options.get("origin").and_then(|o| Some((o.get("latitude")?.as_f64()?, o.get("longitude")?.as_f64()?, o.get("true_north_deg").and_then(Value::as_f64).unwrap_or(0.0))));
    let (lat0, lon0, tn, from_file) = match opt_origin {
        Some((a, b, c)) => (a, b, c, false),
        None => {
            let pts: Vec<(f64, f64)> = found.iter().flat_map(|f| f.2.iter().copied()).collect();
            let (mut lo, mut hi) = ((f64::MAX, f64::MAX), (f64::MIN, f64::MIN));
            for p in &pts { lo = (lo.0.min(p.0), lo.1.min(p.1)); hi = (hi.0.max(p.0), hi.1.max(p.1)); }
            ((lo.0 + hi.0) / 2.0, (lo.1 + hi.1) / 2.0, 0.0, true)
        }
    };
    fid.georeference = if from_file { format!("local frame at the centre of the buildings ({lat0:.6}, {lon0:.6}); the scene georeference is set to it") } else { format!("projected on the tangent plane at the project origin ({lat0:.6}, {lon0:.6})") };
    fid.axes = "x east, y north (true north rotated by the scene's true_north_deg)".into();
    fid.note("positions use a local tangent plane (error under 0.1 m within 5 km)");
    let mut imp = Imported::default();
    let (mut defaults, mut levels_used) = (0usize, 0usize);
    for (id, ext, ring, tags) in found {
        let mut fp: Vec<P2> = ring.iter().map(|(la, lo)| to_local(lat0, lon0, tn, *la, *lo)).collect();
        fp.dedup_by(|a, b| (a[0] - b[0]).hypot(a[1] - b[1]) < 1e-3);
        if fp.len() >= 2 && (fp[0][0] - fp[fp.len() - 1][0]).hypot(fp[0][1] - fp[fp.len() - 1][1]) < 1e-3 { fp.pop(); }
        if fp.len() < 3 || solarcraft_geometry::poly::ring_area(&fp).abs() < 0.5 { fid.lost(format!("{id}: footprint under 0.5 m2")); continue; }
        if !crate::simple_polygon(&fp) { fid.lost(format!("{id}: footprint crosses itself")); continue; }
        let min_h = tags.get("min_height").and_then(|v| parse_length(v)).or_else(|| tags.get("building:min_level").and_then(|v| v.trim().parse::<f64>().ok()).map(|l| l * 3.0)).unwrap_or(0.0);
        let total = if let Some(h) = tags.get("height").and_then(|v| parse_length(v)).filter(|h| *h > 0.0) { h }
            else if let Some(l) = tags.get("building:levels").and_then(|v| v.trim().parse::<f64>().ok()).filter(|l| *l > 0.0) { levels_used += 1; l * 3.0 }
            else { defaults += 1; 6.0 };
        let height = (total - min_h).max(1.0);
        let fp = ridge_along(fp, &tags);
        let (roof, eave) = roof_for(&tags, &fp, height, &mut fid, &id);
        let mut properties: BTreeMap<String, String> = BTreeMap::new();
        properties.insert("osm:id".into(), ext.clone());
        for key in ["building", "building:levels", "height", "roof:shape", "addr:street", "addr:housenumber", "addr:city"] { if let Some(v) = tags.get(key) { properties.insert(format!("osm:{key}"), v.clone()); } }
        let label = tags.get("name").cloned().unwrap_or_else(|| match (tags.get("addr:street"), tags.get("addr:housenumber")) { (Some(s), Some(n)) => format!("{s} {n}"), _ => format!("Building {}", ext.rsplit('/').next().unwrap_or("")) });
        imp.objects.push(Object { id, name: label, layer: "imported".into(), kind: Kind::Building { footprint: fp, base_z: min_h, eave_height: eave, roof, openings: vec![] }, hidden: false, properties, source: Some(Source { format: "osm".into(), file: name.into(), external_id: ext, local_geometry: false }) });
    }
    if levels_used > 0 { fid.note(format!("{levels_used} building(s): height from building:levels x 3 m")); }
    if defaults > 0 { fid.note(format!("{defaults} building(s) without height or levels: 6 m assumed")); }
    fid.lost("OSM tags beyond building, height, levels, roof, name and address; building:part, windows, trees and terrain");
    if imp.objects.is_empty() { return Err("no usable building footprints in the file".into()); }
    imp.georef = from_file.then_some(Georef { latitude: lat0, longitude: lon0, elevation: 0.0, true_north_deg: 0.0 });
    imp.fidelity = fid;
    Ok(imp)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const FILE: &str = r#"<?xml version="1.0"?>
<osm version="0.6">
 <node id="1" lat="47.00000" lon="8.00000"/><node id="2" lat="47.00000" lon="8.00030"/>
 <node id="3" lat="47.00018" lon="8.00030"/><node id="4" lat="47.00018" lon="8.00000"/>
 <node id="5" lat="47.00100" lon="8.00100"/><node id="6" lat="47.00100" lon="8.00120"/>
 <node id="7" lat="47.00110" lon="8.00120"/><node id="8" lat="47.00110" lon="8.00100"/>
 <node id="9" lat="47.00200" lon="8.00000"/><node id="10" lat="47.00200" lon="8.00020"/><node id="11" lat="47.00220" lon="8.00020"/>
 <way id="100"><nd ref="1"/><nd ref="2"/><nd ref="3"/><nd ref="4"/><nd ref="1"/>
   <tag k="building" v="house"/><tag k="building:levels" v="2"/><tag k="roof:shape" v="gabled"/><tag k="roof:angle" v="35"/><tag k="height" v="9.5"/><tag k="name" v="Haus"/></way>
 <way id="101"><nd ref="5"/><nd ref="6"/><nd ref="7"/><nd ref="8"/><nd ref="5"/><tag k="building" v="yes"/><tag k="height" v="30 ft"/></way>
 <way id="102"><nd ref="9"/><nd ref="10"/><nd ref="11"/><tag k="building" v="yes"/></way>
 <way id="103"><nd ref="5"/><nd ref="6"/><nd ref="7"/><nd ref="5"/><tag k="highway" v="service"/></way>
 <way id="104"><nd ref="5"/><nd ref="6"/><nd ref="7"/><nd ref="8"/><nd ref="5"/><tag k="building" v="no"/></way>
</osm>"#;

    #[test]
    fn buildings_become_extruded_footprints_with_roofs() {
        let imp = import(FILE.as_bytes(), "t.osm", &json!({"origin": {"latitude": 47.0, "longitude": 8.0}})).unwrap();
        assert_eq!(imp.objects.len(), 2, "{:?}", imp.fidelity.unsupported);
        let a = &imp.objects[0];
        assert_eq!(a.id, "osm-way-100");
        assert_eq!(a.name, "Haus");
        let Kind::Building { footprint, eave_height, roof, base_z, .. } = &a.kind else { panic!() };
        assert_eq!(*base_z, 0.0);
        // 0.0003 deg lon at 47N = 22.8 m; 0.00018 deg lat = 20.0 m; ridge along the longer side, so edge 0 is 22.8 m.
        let side = |i: usize| { let (p, q) = (footprint[i], footprint[(i + 1) % 4]); (p[0] - q[0]).hypot(p[1] - q[1]) };
        assert!((side(0) - 22.8).abs() < 0.3 && (side(1) - 20.0).abs() < 0.3, "{} {}", side(0), side(1));
        assert!(matches!(roof, Roof::Gable { pitch_deg } if (*pitch_deg - 35.0).abs() < 1e-9));
        // Total height 9.5 m, rise = 10 m * tan 35 = 7.0 m -> eave 2.5 m.
        assert!((eave_height - 2.5).abs() < 0.05, "{eave_height}");
        let Kind::Building { eave_height, roof, .. } = &imp.objects[1].kind else { panic!() };
        assert!((eave_height - 9.144).abs() < 1e-6 && *roof == Roof::Flat);
        assert!(imp.fidelity.unsupported.iter().any(|u| u.contains("open")));
        assert!(imp.georef.is_none());
        assert_eq!(imp.objects[0].source.as_ref().unwrap().external_id, "way/100");
        assert_eq!(imp.objects[0].properties["osm:building"], "house");
        // The buildings validate and take modules like any other.
        let mut s = crate::Scene::new(Georef { latitude: 47.0, longitude: 8.0, elevation: 0.0, true_north_deg: 0.0 });
        s.objects = imp.objects.clone();
        assert!(crate::validate(&s).iter().all(|i| i.severity != "error"), "{:?}", crate::validate(&s));
    }

    #[test]
    fn origin_from_the_file_and_errors() {
        let imp = import(FILE.as_bytes(), "t.osm", &json!({})).unwrap();
        assert!(imp.georef.is_some() && imp.fidelity.georeference.contains("centre"));
        assert!(import(b"<gpx/>", "x", &json!({})).is_err());
        assert!(import(b"<osm><node id='1' lat='1' lon='1'/></osm>", "x", &json!({})).unwrap_err().contains("no building"));
        assert_eq!(parse_length("12.5 m"), Some(12.5));
        assert_eq!(parse_length("40'"), Some(12.192));
        assert_eq!(parse_length("tall"), None);
    }
}
