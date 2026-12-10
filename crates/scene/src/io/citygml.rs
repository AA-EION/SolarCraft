// SPDX-License-Identifier: GPL-3.0-or-later
//! CityGML 2.0 / 3.0 building import, level of detail 2 (INT-007).
//!
//! Each `bldg:Building` (and `BuildingPart`) becomes one imported mesh object. Its faces are the
//! `gml:Polygon`s found under the LoD2 geometry (`lod2MultiSurface`, `lod2Solid`, …) of its
//! `RoofSurface`, `WallSurface`, `GroundSurface`, `ClosureSurface` and outer floor/ceiling
//! surfaces (`boundedBy` in 2.0, `boundary` in 3.0). A building with thematic surfaces uses only
//! those; one with a bare LoD2 solid uses the solid's polygons (`xlink:href` members are resolved).
//! Roof faces come first and are listed in the object property `citygml:roof_faces`
//! (`f0,f1,…`, usable as `<object>/f0` for module placement); roofs facing downward are
//! flipped so they point up, as placement needs.
//!
//! Coordinates: `gml:posList` / `gml:pos` with `srsDimension` 2 or 3 (from the element, an
//! ancestor or the default 3). A projected CRS is made local by subtracting the `gml:Envelope`
//! lower corner (else the minimum over all buildings) horizontally and the lowest vertex
//! vertically; geographic CRS (EPSG 4326/4258/4979, lat lon order) are projected to local
//! metres. UTM CRS (EPSG 258xx, 326xx, 327xx) also give the scene its latitude and longitude.
//! Grid north is not rotated to true north.
//!
//! Not read (reported in the fidelity `unsupported` list): other LoDs, appearance and textures,
//! attributes beyond `gml:id`, name, class and function, windows and doors, terrain, city
//! furniture and vegetation.
use super::{mesh_object, Fidelity, Format, Imported};
use crate::mesh::{self, dot, sub};
use crate::{Georef, MeshFace, V3};
use roxmltree::{Document, Node};
use std::collections::HashMap;

const SURFACES: [&str; 6] = ["RoofSurface", "WallSurface", "GroundSurface", "ClosureSurface", "OuterCeilingSurface", "OuterFloorSurface"];

fn local<'a>(n: &Node<'a, '_>) -> &'a str { n.tag_name().name() }
fn elems<'a, 'b>(n: Node<'a, 'b>) -> impl Iterator<Item = Node<'a, 'b>> { n.children().filter(Node::is_element) }

/// EPSG code in an `srsName` (`EPSG:25832`, `urn:ogc:def:crs:EPSG::25832`, `…/EPSG/0/25832`, compound lists use the first).
pub fn epsg(srs: &str) -> Option<u32> {
    let i = srs.to_ascii_uppercase().find("EPSG")?;
    let rest = &srs[i + 4..];
    let first = rest.split(',').next().unwrap_or("");
    let runs: Vec<&str> = first.split(|c: char| !c.is_ascii_digit()).filter(|r| !r.is_empty()).collect();
    // `EPSG:25832`, `EPSG::25832` and `…/EPSG/0/25832` (version, then code): the code is the last number.
    runs.last()?.parse().ok()
}

fn utm_zone(code: u32) -> Option<(u32, bool)> {
    match code { 25828..=25838 => Some((code - 25800, true)), 32601..=32660 => Some((code - 32600, true)), 32701..=32760 => Some((code - 32700, false)), _ => None }
}

/// Latitude and longitude (degrees) of a UTM position (inverse transverse Mercator, Krüger series, GRS80).
pub fn utm_to_lat_lon(zone: u32, north: bool, easting: f64, northing: f64) -> (f64, f64) {
    let (a, f, k0) = (6_378_137.0_f64, 1.0 / 298.257_222_101, 0.9996);
    let n = f / (2.0 - f);
    let big_a = a / (1.0 + n) * (1.0 + n * n / 4.0 + n.powi(4) / 64.0);
    let beta = [n / 2.0 - 2.0 * n * n / 3.0 + 37.0 * n.powi(3) / 96.0, n * n / 48.0 + n.powi(3) / 15.0, 17.0 * n.powi(3) / 480.0];
    let delta = [2.0 * n - 2.0 * n * n / 3.0 - 2.0 * n.powi(3), 7.0 * n * n / 3.0 - 8.0 * n.powi(3) / 5.0, 56.0 * n.powi(3) / 15.0];
    let xi = (if north { northing } else { northing - 10_000_000.0 }) / (k0 * big_a);
    let eta = (easting - 500_000.0) / (k0 * big_a);
    let (mut xp, mut ep) = (xi, eta);
    for (j, b) in beta.iter().enumerate() {
        let k = 2.0 * (j as f64 + 1.0);
        xp -= b * (k * xi).sin() * (k * eta).cosh();
        ep -= b * (k * xi).cos() * (k * eta).sinh();
    }
    let chi = (xp.sin() / ep.cosh()).asin();
    let phi = chi + delta.iter().enumerate().map(|(j, d)| d * (2.0 * (j as f64 + 1.0) * chi).sin()).sum::<f64>();
    let lon0 = f64::from(zone) * 6.0 - 183.0;
    (phi.to_degrees(), lon0 + ep.sinh().atan2(xp.cos()).to_degrees())
}

struct Ring { pts: Vec<V3> }

fn dim_of(n: Node, default: usize) -> usize {
    n.ancestors().find_map(|a| a.attribute("srsDimension").and_then(|d| d.trim().parse::<usize>().ok())).unwrap_or(default)
}

fn ring_points(ring: Node, skipped: &mut usize) -> Option<Ring> {
    let lin = ring.descendants().filter(Node::is_element).find(|n| matches!(local(n), "posList" | "pos" | "coordinates"));
    let mut vals: Vec<f64> = vec![];
    let dim;
    if let Some(l) = lin.filter(|n| local(n) == "posList") {
        dim = dim_of(l, 3);
        vals = l.text()?.split_whitespace().filter_map(|x| x.parse().ok()).collect();
    } else {
        dim = ring.descendants().find(|n| local(n) == "pos").map_or(3, |p| dim_of(p, 3));
        for p in ring.descendants().filter(|n| n.is_element() && local(n) == "pos") { vals.extend(p.text().unwrap_or("").split_whitespace().filter_map(|x| x.parse::<f64>().ok())); }
    }
    if !(2..=3).contains(&dim) || vals.len() < 3 * dim || !vals.len().is_multiple_of(dim) { *skipped += 1; return None; }
    let mut pts: Vec<V3> = vals.chunks(dim).map(|c| [c[0], c[1], if dim == 3 { c[2] } else { 0.0 }]).collect();
    if pts.len() > 1 && pts.first() == pts.last() { pts.pop(); }
    if pts.len() < 3 { *skipped += 1; return None; }
    Some(Ring { pts })
}

struct Poly { outer: Ring, holes: Vec<Ring> }

fn polygon(n: Node, skipped: &mut usize) -> Option<Poly> {
    let mut outer = None;
    let mut holes = vec![];
    for c in elems(n) {
        match local(&c) {
            "exterior" => outer = ring_points(c, skipped),
            "interior" => holes.extend(ring_points(c, skipped)),
            _ => {}
        }
    }
    outer.map(|outer| Poly { outer, holes })
}

/// Polygons below `n`, resolving `xlink:href` members through `ids`, not entering nested buildings.
fn collect_polys<'a, 'b>(n: Node<'a, 'b>, ids: &HashMap<&'a str, Node<'a, 'b>>, lod2_only: bool, out: &mut Vec<Node<'a, 'b>>, depth: u32) {
    for c in elems(n) {
        match local(&c) {
            "Building" | "BuildingPart" => continue,
            "Polygon" => { if !lod2_only || c.ancestors().any(|a| local(&a).starts_with("lod2")) { out.push(c); } }
            _ => {
                if let Some(h) = c.attributes().find(|a| a.name() == "href").map(|a| a.value().trim_start_matches('#')) {
                    if depth < 4 && c.ancestors().any(|a| local(&a).starts_with("lod2")) { if let Some(t) = ids.get(h) { if local(t) == "Polygon" { out.push(*t); } else { collect_polys(*t, ids, false, out, depth + 1); } } }
                }
                collect_polys(c, ids, lod2_only, out, depth);
            }
        }
    }
}

struct Surf { role: &'static str, poly: Poly }

fn text_of<'a>(n: Node<'a, '_>, name: &str) -> Option<&'a str> { elems(n).find(|c| local(c) == name).and_then(|c| c.text()).map(str::trim).filter(|t| !t.is_empty()) }

pub fn import(bytes: &[u8], name: &str) -> Result<Imported, String> {
    let text = String::from_utf8_lossy(bytes);
    let doc = Document::parse_with_options(&text, roxmltree::ParsingOptions { allow_dtd: true, ..Default::default() }).map_err(|e| format!("CityGML is not well-formed XML: {e}"))?;
    let root = doc.root_element();
    if !text.contains("citygml") && !text.contains("CityModel") { return Err("not a CityGML file (no CityModel / citygml namespace)".into()); }
    let ids: HashMap<&str, Node> = doc.descendants().filter(Node::is_element).filter_map(|n| n.attributes().find(|a| a.name() == "id").map(|a| (a.value(), n))).collect();
    let version = if text.contains("citygml/3.0") || text.contains("/building/3.0") { "3.0" } else if text.contains("citygml/2.0") || text.contains("/building/2.0") { "2.0" } else { "unknown version" };
    let envelope = root.descendants().find(|n| n.is_element() && local(n) == "Envelope");
    let srs = envelope.and_then(|e| e.attribute("srsName")).or_else(|| doc.descendants().filter(Node::is_element).find_map(|n| n.attribute("srsName"))).unwrap_or("");
    let code = epsg(srs);
    let geographic = matches!(code, Some(4326 | 4258 | 4979 | 4937 | 4269));
    let mut fid = Fidelity { format: Format::Gml.name().into(), direction: "import".into(), units: "m".into(), ..Default::default() };
    fid.axes = "x east, y north, z up".into();
    fid.note(format!("CityGML {version}, level of detail 2 buildings"));
    let mut skipped_rings = 0usize;
    // Collect buildings (parts are separate objects).
    struct B { id: String, name: String, class: String, surfaces: Vec<Surf> }
    let mut buildings: Vec<B> = vec![];
    let (mut no_lod2, mut unknown_surface) = (0usize, 0usize);
    for (k, b) in doc.descendants().filter(|n| n.is_element() && matches!(local(n), "Building" | "BuildingPart")).enumerate() {
        let gid = b.attributes().find(|a| a.name() == "id").map_or_else(|| format!("building-{}", k + 1), |a| a.value().to_string());
        let mut surfaces = vec![];
        // Thematic surfaces owned by this building (not by a nested part).
        let owned: Vec<Node> = b.descendants().filter(|n| n.is_element() && SURFACES.contains(&local(n)))
            .filter(|n| n.ancestors().find(|a| matches!(local(a), "Building" | "BuildingPart")) == Some(b)).collect();
        for s in &owned {
            let mut polys = vec![];
            collect_polys(*s, &ids, true, &mut polys, 0);
            let role = match local(s) { "RoofSurface" => "roof", "GroundSurface" | "OuterFloorSurface" => "floor", _ => "wall" };
            for p in polys { if let Some(poly) = polygon(p, &mut skipped_rings) { surfaces.push(Surf { role, poly }); } }
        }
        if surfaces.is_empty() {
            let mut polys = vec![];
            collect_polys(b, &ids, true, &mut polys, 0);
            polys.dedup_by(|a, c| a == c);
            for p in polys { if let Some(poly) = polygon(p, &mut skipped_rings) { surfaces.push(Surf { role: "other", poly }); } }
        }
        if surfaces.is_empty() { no_lod2 += 1; continue; }
        unknown_surface += surfaces.iter().filter(|s| s.role == "other").count();
        buildings.push(B { id: gid, name: text_of(b, "name").unwrap_or("").to_string(), class: text_of(b, "class").or_else(|| text_of(b, "function")).unwrap_or("").to_string(), surfaces });
    }
    if buildings.is_empty() { return Err("no Building with LoD2 geometry (lod2MultiSurface / lod2Solid) found".into()); }
    if no_lod2 > 0 { fid.lost(format!("{no_lod2} buildings without LoD2 geometry")); }
    if skipped_rings > 0 { fid.lost(format!("{skipped_rings} degenerate or malformed rings")); }
    if unknown_surface > 0 { fid.note(format!("{unknown_surface} polygons of a bare LoD2 solid have no roof/wall class; they are imported as plain faces and no roof faces are listed for them")); }
    for what in ["lod1Solid", "lod3MultiSurface", "lod3Solid", "lod4Solid", "Window", "Door", "textureMap", "ParameterizedTexture", "GenericAttribute"] {
        let n = doc.descendants().filter(|x| x.is_element() && local(x) == what).count();
        if n > 0 { fid.lost(format!("{n} × {what}")); }
    }
    // Local frame.
    let all = buildings.iter().flat_map(|b| b.surfaces.iter()).flat_map(|s| s.poly.outer.pts.iter());
    let mut lo = [f64::MAX; 3];
    for p in all { for k in 0..3 { lo[k] = lo[k].min(p[k]); } }
    let corner: Option<Vec<f64>> = envelope.and_then(|e| e.descendants().find(|n| local(n) == "lowerCorner")).and_then(|c| c.text()).map(|t| t.split_whitespace().filter_map(|x| x.parse().ok()).collect());
    let (ox, oy) = match (&corner, geographic) { (Some(c), false) if c.len() >= 2 => (c[0], c[1]), _ => (lo[0], lo[1]) };
    let oz = lo[2];
    let (mut georef, mut conv): (Option<Georef>, Box<dyn Fn(V3) -> V3>) = (None, Box::new(move |p| [p[0] - ox, p[1] - oy, p[2] - oz]));
    if geographic {
        // Axis order lat, lon (EPSG definition); the first vertex is the local origin.
        let (lat0, lon0) = (lo[0], lo[1]);
        let r = 6_371_008.8_f64;
        let k = lat0.to_radians().cos();
        conv = Box::new(move |p| [(p[1] - lon0).to_radians() * r * k, (p[0] - lat0).to_radians() * r, p[2] - oz]);
        georef = Some(Georef { latitude: lat0, longitude: lon0, elevation: oz, true_north_deg: 0.0 });
        fid.georeference = format!("geographic CRS {}: positions projected to local metres around the lowest-latitude corner", srs);
        fid.note("coordinates are latitude, longitude (EPSG axis order) and are converted to local metres (equirectangular)");
    } else if let Some((zone, north)) = code.and_then(utm_zone) {
        let (lat, lon) = utm_to_lat_lon(zone, north, ox, oy);
        georef = Some(Georef { latitude: lat, longitude: lon, elevation: 0.0, true_north_deg: 0.0 });
        fid.georeference = format!("EPSG:{} (UTM zone {zone}{}) converted for the scene origin; grid north is used as north", code.unwrap_or(0), if north { "N" } else { "S" });
    } else {
        fid.georeference = match code { Some(c) => format!("EPSG:{c} is not converted to latitude/longitude; the scene keeps its own georeference"), None => "no srsName in the file; the scene keeps its own georeference".into() };
    }
    fid.note(format!("positions are relative to the {} and the lowest vertex ({oz:.2} m)", if corner.is_some() && !geographic { "envelope lower corner" } else { "south-west corner of the data" }));
    let mut imp = Imported { georef, ..Default::default() };
    let mut reoriented = 0usize;
    let mut used = std::collections::HashSet::new();
    for (k, b) in buildings.into_iter().enumerate() {
        let mut roofs = vec![];
        let mut rest = vec![];
        for s in b.surfaces {
            let tr = |r: &Ring| -> Vec<V3> { r.pts.iter().map(|p| conv(*p)).collect() };
            let mut face = MeshFace { outer: tr(&s.poly.outer), holes: s.poly.holes.iter().map(tr).collect() };
            if s.role == "roof" && mesh::normal(&face.outer)[2] < 0.0 {
                face.outer.reverse();
                for h in &mut face.holes { h.reverse(); }
                reoriented += 1;
            }
            // Non-planar polygons are split into triangles so area and shading stay exact.
            let n = mesh::normal(&face.outer);
            let planar = face.outer.iter().all(|p| dot(sub(*p, face.outer[0]), n).abs() < 1e-3) && face.holes.is_empty() || face.outer.len() == 3;
            let faces = if planar || !face.holes.is_empty() { vec![face] } else {
                fid.note("non-planar polygons split into triangles");
                (1..face.outer.len() - 1).map(|i| MeshFace { outer: vec![face.outer[0], face.outer[i], face.outer[i + 1]], holes: vec![] }).collect()
            };
            if s.role == "roof" { roofs.extend(faces); } else { rest.extend(faces); }
        }
        let roof_count = roofs.len();
        let mut faces = roofs;
        faces.extend(rest);
        let area = |f: &MeshFace| mesh::area(&mesh::Face { id: String::new(), object: String::new(), role: mesh::Role::Imported, outer: f.outer.clone(), holes: f.holes.clone(), opacity: 1.0 });
        let roof_area: f64 = faces[..roof_count].iter().map(area).sum();
        fid.triangles += faces.iter().map(|f| f.outer.len() - 2).sum::<usize>();
        let mut id = super::sanitize(&b.id);
        if id == "imported" { id = format!("building-{}", k + 1); }
        while !used.insert(id.clone()) { id.push('_'); }
        let label = if b.name.is_empty() { b.id.clone() } else { b.name.clone() };
        let mut o = mesh_object(id, label, name, Format::Gml, b.id.clone(), faces, 1.0, "buildings");
        o.properties.insert("citygml:id".into(), b.id);
        if !b.class.is_empty() { o.properties.insert("citygml:class".into(), b.class); }
        o.properties.insert("citygml:roof_faces".into(), (0..roof_count).map(|i| format!("f{i}")).collect::<Vec<_>>().join(","));
        o.properties.insert("citygml:roof_area_m2".into(), format!("{roof_area:.3}"));
        imp.objects.push(o);
    }
    if reoriented > 0 { fid.note(format!("{reoriented} roof faces pointed downward and were flipped to face up")); }
    imp.fidelity = fid;
    Ok(imp)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mesh::{area, Face, Role};

    fn ring(pts: &[[f64; 3]]) -> String {
        let mut v: Vec<[f64; 3]> = pts.to_vec();
        v.push(pts[0]);
        v.iter().map(|p| format!("{} {} {}", p[0], p[1], p[2])).collect::<Vec<_>>().join(" ")
    }
    fn poly(pts: &[[f64; 3]]) -> String { format!("<gml:Polygon><gml:exterior><gml:LinearRing><gml:posList srsDimension=\"3\">{}</gml:posList></gml:LinearRing></gml:exterior></gml:Polygon>", ring(pts)) }

    /// Gable house 10 m (x) by 8 m (y), eaves 3 m, ridge 5.5 m along x, in UTM 32N with a 3.0-style or 2.0-style wrapper.
    fn house(v3: bool, e0: f64, n0: f64, z0: f64, flip_roof: bool) -> String {
        let p = |x: f64, y: f64, z: f64| [e0 + x, n0 + y, z0 + z];
        let (a, b, c, d) = (p(0.0, 0.0, 0.0), p(10.0, 0.0, 0.0), p(10.0, 8.0, 0.0), p(0.0, 8.0, 0.0));
        let (ae, be, ce, de) = (p(0.0, 0.0, 3.0), p(10.0, 0.0, 3.0), p(10.0, 8.0, 3.0), p(0.0, 8.0, 3.0));
        let (r0, r1) = (p(0.0, 4.0, 5.5), p(10.0, 4.0, 5.5));
        let surf = |class: &str, polys: Vec<String>| {
            let rel = if v3 { "boundary" } else { "boundedBy" };
            format!("<{rel}><bldg:{class}><bldg:lod2MultiSurface><gml:MultiSurface>{}</gml:MultiSurface></bldg:lod2MultiSurface></bldg:{class}></{rel}>", polys.iter().map(|x| format!("<gml:surfaceMember>{x}</gml:surfaceMember>")).collect::<String>())
        };
        // Roof polygons wound clockwise seen from above (normal down) unless `flip_roof`.
        let (roof_s, roof_n) = (poly(&[be, ae, r0, r1]), poly(&[ce, r1, r0, de]));
        let (roof_s, roof_n) = if flip_roof { (poly(&[r1, r0, ae, be]), poly(&[de, r0, r1, ce])) } else { (roof_s, roof_n) };
        let body = [
            surf("GroundSurface", vec![poly(&[a, d, c, b])]),
            surf("WallSurface", vec![poly(&[a, b, be, ae]), poly(&[c, d, de, ce]), poly(&[b, c, ce, r1, be]), poly(&[d, a, ae, r0, de])]),
            surf("RoofSurface", vec![roof_s, roof_n]),
        ].concat();
        let (ns_b, ns_c) = if v3 { ("http://www.opengis.net/citygml/building/3.0", "http://www.opengis.net/citygml/3.0") } else { ("http://www.opengis.net/citygml/building/2.0", "http://www.opengis.net/citygml/2.0") };
        format!("<?xml version=\"1.0\" encoding=\"UTF-8\"?><core:CityModel xmlns:core=\"{ns_c}\" xmlns:bldg=\"{ns_b}\" xmlns:gml=\"http://www.opengis.net/gml\">\
            <gml:boundedBy><gml:Envelope srsName=\"urn:ogc:def:crs:EPSG::25832\" srsDimension=\"3\"><gml:lowerCorner>{} {} {}</gml:lowerCorner><gml:upperCorner>{} {} {}</gml:upperCorner></gml:Envelope></gml:boundedBy>\
            <core:cityObjectMember><bldg:Building gml:id=\"DEBY_house1\"><gml:name>Test house</gml:name><bldg:class>1000</bldg:class>{body}</bldg:Building></core:cityObjectMember></core:CityModel>",
            e0, n0, z0, e0 + 10.0, n0 + 8.0, z0 + 5.5)
    }

    fn roof_area(imp: &Imported) -> f64 {
        let o = &imp.objects[0];
        let crate::Kind::Mesh { faces, .. } = &o.kind else { panic!() };
        o.properties["citygml:roof_faces"].split(',').map(|f| { let i: usize = f[1..].parse().unwrap(); let m = &faces[i]; area(&Face { id: String::new(), object: String::new(), role: Role::Imported, outer: m.outer.clone(), holes: m.holes.clone(), opacity: 1.0 }) }).sum()
    }

    #[test]
    fn gable_house_roof_area_matches_the_analytic_value_in_both_versions() {
        let analytic = 2.0 * 10.0 * (4.0_f64 * 4.0 + 2.5 * 2.5).sqrt();
        for (v3, flip) in [(false, false), (true, false), (false, true)] {
            let xml = house(v3, 691_250.0, 5_334_100.0, 519.0, flip);
            let imp = import(xml.as_bytes(), "house.gml").unwrap();
            assert_eq!(imp.objects.len(), 1);
            let o = &imp.objects[0];
            assert_eq!(o.id, "DEBY_house1");
            assert_eq!(o.name, "Test house");
            let a = roof_area(&imp);
            assert!((a / analytic - 1.0).abs() < 0.01, "roof area {a} vs {analytic} (v3 {v3}, flip {flip})");
            assert!((o.properties["citygml:roof_area_m2"].parse::<f64>().unwrap() / analytic - 1.0).abs() < 0.01);
            assert_eq!(o.properties["citygml:roof_faces"], "f0,f1");
            let crate::Kind::Mesh { faces, .. } = &o.kind else { panic!() };
            assert_eq!(faces.len(), 2 + 4 + 1);
            // Local frame: ground at z = 0, corner at the origin; both roofs face up.
            let zmin = faces.iter().flat_map(|f| f.outer.iter()).map(|p| p[2]).fold(f64::MAX, f64::min);
            assert!(zmin.abs() < 1e-9);
            for f in &faces[..2] { assert!(mesh::normal(&f.outer)[2] > 0.5); }
            let g = imp.georef.expect("UTM gives a georeference");
            assert!((g.latitude - 48.13).abs() < 0.1 && (g.longitude - 11.6).abs() < 0.1, "{g:?}");
            assert!(imp.fidelity.georeference.contains("25832"));
            assert!(imp.fidelity.conversions.iter().any(|c| c.contains(if v3 { "CityGML 3.0" } else { "CityGML 2.0" })));
            // The default winding points down (CityGML outward normals are not guaranteed up); `flip_roof` gives upward rings.
            assert_eq!(imp.fidelity.conversions.iter().any(|c| c.contains("flipped")), !flip);
        }
    }

    #[test]
    fn imported_roof_faces_take_modules() {
        use crate::place::{FieldLayout, ModuleDims, Mount};
        use crate::{apply, Edit, Georef, Scene};
        let imp = import(house(false, 691_250.0, 5_334_100.0, 519.0, false).as_bytes(), "house.gml").unwrap();
        let o = &imp.objects[0];
        let edits = vec![
            Edit::AddObject { id: Some(o.id.clone()), name: o.name.clone(), layer: None, kind: o.kind.clone(), properties: o.properties.clone(), source: o.source.clone() },
            Edit::AddField { id: Some("fld".into()), name: "Roof".into(), array_id: None, mount: Mount::Roof { face: format!("{}/f0", o.id), standoff: 0.1 }, module: ModuleDims::default(), layout: FieldLayout::default(), source: None },
            Edit::PlaceModules { field: "fld".into() },
        ];
        let (scene, _) = apply(&Scene::new(Georef::default()), &edits).unwrap();
        assert!(scene.fields[0].modules.len() > 10, "{} modules", scene.fields[0].modules.len());
    }

    #[test]
    fn utm_inverse_matches_known_points() {
        let (lat, lon) = utm_to_lat_lon(32, true, 500_000.0, 0.0);
        assert!(lat.abs() < 1e-9 && (lon - 9.0).abs() < 1e-9);
        // 50 degrees north on the central meridian: northing 5 538 630.7 m (meridian arc x 0.9996).
        let (lat, lon) = utm_to_lat_lon(33, true, 500_000.0, 5_538_630.7);
        assert!((lat - 50.0).abs() < 1e-4 && (lon - 15.0).abs() < 1e-9, "{lat} {lon}");
        assert_eq!(epsg("urn:ogc:def:crs:EPSG::25832"), Some(25832));
        assert_eq!(epsg("EPSG:4326"), Some(4326));
        assert_eq!(epsg("http://www.opengis.net/def/crs/EPSG/0/3035"), Some(3035));
        assert_eq!(epsg("urn:ogc:def:crs,crs:EPSG::25832,crs:EPSG::7837"), Some(25832));
    }

    #[test]
    fn solid_with_hrefs_unknown_crs_and_rejects() {
        // A bare lod2Solid whose members reference polygons defined elsewhere in the file.
        let sq = |z: f64| poly(&[[0.0, 0.0, z], [4.0, 0.0, z], [4.0, 3.0, z], [0.0, 3.0, z]]);
        let xml = format!("<CityModel xmlns=\"http://www.opengis.net/citygml/2.0\" xmlns:bldg=\"http://www.opengis.net/citygml/building/2.0\" xmlns:gml=\"http://www.opengis.net/gml\" xmlns:xlink=\"http://www.w3.org/1999/xlink\">\
            <cityObjectMember><bldg:Building gml:id=\"b1\"><bldg:lod2Solid><gml:Solid><gml:exterior><gml:CompositeSurface><gml:surfaceMember xlink:href=\"#p1\"/><gml:surfaceMember xlink:href=\"#p2\"/></gml:CompositeSurface></gml:exterior></gml:Solid></bldg:lod2Solid></bldg:Building></cityObjectMember>\
            <cityObjectMember><bldg:Building gml:id=\"b2\"><bldg:lod1Solid><gml:Solid/></bldg:lod1Solid></bldg:Building></cityObjectMember>\
            <lib>{}{}</lib></CityModel>", sq(0.0).replace("<gml:Polygon>", "<gml:Polygon gml:id=\"p1\">"), sq(3.0).replace("<gml:Polygon>", "<gml:Polygon gml:id=\"p2\">"));
        let imp = import(xml.as_bytes(), "x.gml").unwrap();
        assert_eq!(imp.objects.len(), 1, "b2 has no LoD2 geometry");
        let crate::Kind::Mesh { faces, .. } = &imp.objects[0].kind else { panic!() };
        assert_eq!(faces.len(), 2);
        assert!(imp.georef.is_none());
        assert!(imp.fidelity.georeference.contains("no srsName"));
        assert!(imp.fidelity.unsupported.iter().any(|u| u.contains("without LoD2")), "{:?}", imp.fidelity.unsupported);
        assert_eq!(imp.objects[0].properties["citygml:roof_faces"], "");
        assert!(import(b"<a/>", "x.gml").is_err());
        assert!(import(b"not xml", "x.gml").is_err());
    }
}
