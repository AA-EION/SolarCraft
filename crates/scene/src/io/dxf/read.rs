// SPDX-License-Identifier: GPL-3.0-or-later
//! ASCII DXF reader, R12 through the R2000+ family (AC1009 … AC1032).
//!
//! Read: 3DFACE; LWPOLYLINE and POLYLINE (elevation, thickness and the
//! extrusion direction are applied; closed flat ones become building
//! footprints, closed tilted ones become faces); POLYFACE MESH and polygon
//! mesh POLYLINEs (flags 64 / 16); the MESH entity (AC1021+, faces as vertex
//! index lists); INSERT of BLOCKS with scale, rotation, extrusion and nesting
//! (depth 8); `$INSUNITS` and `$ACADVER`. DWG is not read (see NOT_SUPPORTED).
use super::super::{Fidelity, Format, Imported};
use crate::mesh::{self, cross, dot, norm, sub};
use crate::{Kind, MeshFace, Object, Roof, Source, P2, V3};
use serde_json::Value;
use std::collections::{BTreeMap, HashMap, HashSet};

pub(super) type Ent<'a> = (&'a str, Vec<(i32, &'a str)>);

/// $INSUNITS → metres per unit.
fn unit_scale(code: i64) -> Option<f64> {
    Some(match code {
        0 | 6 => 1.0, 1 => 0.0254, 2 => 0.3048, 3 => 1609.344, 4 => 0.001, 5 => 0.01, 7 => 1000.0, 8 => 2.54e-8, 9 => 2.54e-5,
        10 => 0.9144, 12 => 1e-9, 13 => 1e-6, 14 => 0.1, 15 => 10.0, 16 => 100.0, 21 => 1200.0 / 3937.0, _ => return None,
    })
}

/// Affine map: rows of the linear part and the translation.
#[derive(Clone, Copy)]
struct Xf { m: [[f64; 3]; 3], t: V3 }
impl Xf {
    fn id() -> Xf { Xf { m: [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]], t: [0.0; 3] } }
    fn at(&self, p: V3) -> V3 { [0, 1, 2].map(|r| self.m[r][0] * p[0] + self.m[r][1] * p[1] + self.m[r][2] * p[2] + self.t[r]) }
    /// `self` applied after `b`.
    fn after(&self, b: &Xf) -> Xf {
        let mut m = [[0.0; 3]; 3];
        for r in 0..3 { for c in 0..3 { m[r][c] = (0..3).map(|k| self.m[r][k] * b.m[k][c]).sum(); } }
        Xf { m, t: self.at(b.t) }
    }
}

/// Object coordinate system of an entity with extrusion direction `n`.
fn ocs(n: V3) -> Xf {
    let n = norm(n);
    if dot(n, n) < 0.5 || (n[0].abs() < 1e-9 && n[1].abs() < 1e-9 && n[2] > 0.0) { return Xf::id(); }
    let ax = if n[0].abs() < 1.0 / 64.0 && n[1].abs() < 1.0 / 64.0 { norm(cross([0.0, 1.0, 0.0], n)) } else { norm(cross([0.0, 0.0, 1.0], n)) };
    let ay = norm(cross(n, ax));
    Xf { m: [[ax[0], ay[0], n[0]], [ax[1], ay[1], n[1]], [ax[2], ay[2], n[2]]], t: [0.0; 3] }
}

fn num(e: &[(i32, &str)], code: i32) -> Option<f64> { e.iter().find(|x| x.0 == code).and_then(|x| x.1.parse::<f64>().ok()) }
fn text<'a>(e: &[(i32, &'a str)], code: i32) -> Option<&'a str> { e.iter().find(|x| x.0 == code).map(|x| x.1) }
fn extrusion(e: &[(i32, &str)]) -> V3 { [num(e, 210).unwrap_or(0.0), num(e, 220).unwrap_or(0.0), num(e, 230).unwrap_or(1.0)] }

/// Splits group-code pairs into entities up to `ENDSEC` (or `ENDBLK` when `stop_blk`).
pub(super) fn entities<'a>(pairs: &[(i32, &'a str)]) -> Vec<Ent<'a>> {
    let mut ents: Vec<Ent> = vec![];
    for &(c, v) in pairs {
        if c == 0 { ents.push((v, vec![])); } else if let Some(e) = ents.last_mut() { e.1.push((c, v)); }
    }
    ents
}

/// A planar polygon as one face when planar, else a fan of triangles.
fn push_poly(out: &mut Vec<MeshFace>, mut v: Vec<V3>) {
    v.dedup_by(|a, b| mesh::dist(*a, *b) < 1e-9);
    while v.len() >= 3 && mesh::dist(v[0], *v.last().unwrap()) < 1e-9 { v.pop(); }
    if v.len() < 3 { return; }
    if v.len() == 3 { out.push(MeshFace { outer: v, holes: vec![] }); return; }
    let n = mesh::normal(&v);
    let tol = 1e-6 * v.iter().map(|p| mesh::dist(*p, v[0])).fold(1.0, f64::max);
    if dot(n, n) > 0.5 && v.iter().all(|p| dot(n, sub(*p, v[0])).abs() <= tol) { out.push(MeshFace { outer: v, holes: vec![] }); return; }
    for k in 1..v.len() - 1 { out.push(MeshFace { outer: vec![v[0], v[k], v[k + 1]], holes: vec![] }); }
}

struct Ctx<'a> {
    sc: f64,
    blocks: HashMap<String, (V3, Vec<Ent<'a>>)>,
    meshes: BTreeMap<String, Vec<MeshFace>>,
    footprints: Vec<(String, Vec<P2>, f64, f64)>,
    other: BTreeMap<String, usize>,
    notes: Vec<String>,
}

impl Ctx<'_> {
    fn miss(&mut self, k: impl Into<String>) { *self.other.entry(k.into()).or_default() += 1; }
    fn p(&self, xf: &Xf, p: V3) -> V3 { let q = xf.at(p); [q[0] * self.sc, q[1] * self.sc, q[2] * self.sc] }

    fn run(&mut self, ents: &[Ent], xf: &Xf, parent_layer: Option<&str>, depth: usize) {
        let mut i = 0;
        while i < ents.len() {
            let (kind, e) = (&ents[i].0, &ents[i].1);
            let own = e.iter().find(|x| x.0 == 8).map_or("0", |x| x.1);
            let layer = match (own, parent_layer) { ("0", Some(p)) => p.to_string(), _ => own.to_string() };
            let plan = layer.starts_with("SC_PLAN") || layer.starts_with("SC_SHEET");
            match *kind {
                "3DFACE" => {
                    let p = |k: i32| -> Option<V3> { Some(self.p(xf, [num(e, 10 + k)?, num(e, 20 + k)?, num(e, 30 + k).unwrap_or(0.0)])) };
                    let v: Vec<V3> = [0, 1, 2, 3].iter().filter_map(|k| p(*k)).collect();
                    let mut fs = vec![];
                    push_poly(&mut fs, v);
                    self.meshes.entry(layer).or_default().extend(fs);
                }
                "LWPOLYLINE" => {
                    if plan { i += 1; continue; }
                    let closed = num(e, 70).unwrap_or(0.0) as i64 & 1 == 1;
                    let elev = num(e, 38).unwrap_or(0.0);
                    let xs: Vec<f64> = e.iter().filter(|x| x.0 == 10).filter_map(|x| x.1.parse().ok()).collect();
                    let ys: Vec<f64> = e.iter().filter(|x| x.0 == 20).filter_map(|x| x.1.parse().ok()).collect();
                    if e.iter().any(|x| x.0 == 42 && x.1.parse::<f64>().is_ok_and(|b| b != 0.0)) { self.notes.push("polyline arc segments (bulge) are read as straight lines".into()); }
                    let full = xf.after(&ocs(extrusion(e)));
                    let pts: Vec<V3> = xs.iter().zip(&ys).map(|(x, y)| self.p(&full, [*x, *y, elev])).collect();
                    let thick = num(e, 39).unwrap_or(0.0) * self.sc;
                    if closed && pts.len() >= 3 { self.closed(layer, pts, thick); } else { self.miss("open LWPOLYLINE"); }
                }
                "POLYLINE" => {
                    let flags = num(e, 70).unwrap_or(0.0) as i64;
                    let thick = num(e, 39).unwrap_or(0.0) * self.sc;
                    let (m, n) = (num(e, 71).unwrap_or(0.0) as usize, num(e, 72).unwrap_or(0.0) as usize);
                    let full = if flags & (8 | 16 | 64) == 0 { xf.after(&ocs(extrusion(e))) } else { *xf };
                    let mut verts: Vec<(i64, V3, [i64; 4])> = vec![];
                    let mut j = i + 1;
                    while j < ents.len() && ents[j].0 == "VERTEX" {
                        let v = &ents[j].1;
                        let idx = [71, 72, 73, 74].map(|c| num(v, c).unwrap_or(0.0) as i64);
                        verts.push((num(v, 70).unwrap_or(0.0) as i64, self.p(&full, [num(v, 10).unwrap_or(0.0), num(v, 20).unwrap_or(0.0), num(v, 30).unwrap_or(0.0)]), idx));
                        j += 1;
                    }
                    if j < ents.len() && ents[j].0 == "SEQEND" { j += 1; }
                    i = j;
                    if plan { continue; }
                    if flags & 64 != 0 {
                        // Polyface mesh: coordinate vertices (flag 64), then face records (flag 128).
                        let pts: Vec<V3> = verts.iter().filter(|v| v.0 & 64 != 0).map(|v| v.1).collect();
                        let mut fs = vec![];
                        for (vf, _, idx) in verts.iter().filter(|v| v.0 & 128 != 0 && v.0 & 64 == 0) {
                            let _ = vf;
                            let ring: Vec<V3> = idx.iter().take_while(|k| **k != 0).filter_map(|k| pts.get((k.unsigned_abs() as usize).wrapping_sub(1)).copied()).collect();
                            push_poly(&mut fs, ring);
                        }
                        self.meshes.entry(layer).or_default().extend(fs);
                    } else if flags & 16 != 0 {
                        // Polygon mesh: m × n grid of vertices, quads between neighbours.
                        let g: Vec<V3> = verts.iter().filter(|v| v.0 & 64 != 0 || v.0 & 128 == 0).map(|v| v.1).collect();
                        let mut fs = vec![];
                        if m >= 2 && n >= 2 && g.len() >= m * n {
                            let (cm, cn) = (flags & 1 != 0, flags & 32 != 0);
                            for a in 0..if cm { m } else { m - 1 } { for b in 0..if cn { n } else { n - 1 } {
                                let (a1, b1) = ((a + 1) % m, (b + 1) % n);
                                push_poly(&mut fs, vec![g[a * n + b], g[a1 * n + b], g[a1 * n + b1], g[a * n + b1]]);
                            } }
                        } else { self.miss("incomplete polygon mesh POLYLINE"); }
                        self.meshes.entry(layer).or_default().extend(fs);
                    } else if flags & 1 == 1 && verts.len() >= 3 {
                        let pts: Vec<V3> = verts.iter().map(|v| v.1).collect();
                        self.closed(layer, pts, thick);
                    } else { self.miss("open POLYLINE"); }
                    continue;
                }
                "MESH" => {
                    let nv = num(e, 92).unwrap_or(0.0) as usize;
                    let mut pts: Vec<V3> = vec![];
                    let mut k = 0;
                    while k < e.len() {
                        if e[k].0 == 10 && k + 2 < e.len() && e[k + 1].0 == 20 && e[k + 2].0 == 30 {
                            pts.push(self.p(xf, [e[k].1.parse().unwrap_or(0.0), e[k + 1].1.parse().unwrap_or(0.0), e[k + 2].1.parse().unwrap_or(0.0)]));
                            k += 3;
                        } else { k += 1; }
                    }
                    let mut fs = vec![];
                    if let Some(f0) = e.iter().position(|x| x.0 == 93) {
                        let total: usize = e[f0].1.parse().unwrap_or(0);
                        let ints: Vec<i64> = e[f0 + 1..].iter().take_while(|x| x.0 == 90).take(total).filter_map(|x| x.1.parse().ok()).collect();
                        let mut q = 0;
                        while q < ints.len() {
                            let c = ints[q].max(0) as usize;
                            let ring: Vec<V3> = ints[q + 1..(q + 1 + c).min(ints.len())].iter().filter_map(|ix| pts.get(*ix as usize).copied()).collect();
                            push_poly(&mut fs, ring);
                            q += 1 + c;
                        }
                    }
                    if nv != pts.len() && nv != 0 { self.notes.push("MESH vertex count differs from the vertices present".into()); }
                    if fs.is_empty() { self.miss("MESH without faces"); } else if text(e, 72).and_then(|s| s.parse::<i64>().ok()).is_some_and(|s| s > 0) { self.notes.push("MESH subdivision levels are ignored (level-0 control mesh imported)".into()); }
                    self.meshes.entry(layer).or_default().extend(fs);
                }
                "INSERT" => {
                    if plan { i += 1; continue; }
                    let bname = text(e, 2).unwrap_or("");
                    let Some((base, bents)) = self.blocks.get(bname).map(|(b, v)| (*b, v.clone())) else { self.miss(format!("INSERT of unknown block {bname}")); i += 1; continue };
                    if depth >= 8 { self.miss("INSERT nested deeper than 8"); i += 1; continue; }
                    if num(e, 70).unwrap_or(1.0) > 1.0 || num(e, 71).unwrap_or(1.0) > 1.0 { self.notes.push("INSERT row/column arrays place only the first instance".into()); }
                    let (sx, sy, sz) = (num(e, 41).unwrap_or(1.0), num(e, 42).unwrap_or(1.0), num(e, 43).unwrap_or(1.0));
                    let (c, s) = (num(e, 50).unwrap_or(0.0).to_radians().cos(), num(e, 50).unwrap_or(0.0).to_radians().sin());
                    let ins = [num(e, 10).unwrap_or(0.0), num(e, 20).unwrap_or(0.0), num(e, 30).unwrap_or(0.0)];
                    let lin = Xf { m: [[c * sx, -s * sy, 0.0], [s * sx, c * sy, 0.0], [0.0, 0.0, sz]], t: [0.0; 3] };
                    let local = Xf { m: lin.m, t: [ins[0] - lin.at(base)[0], ins[1] - lin.at(base)[1], ins[2] - lin.at(base)[2]] };
                    let total = xf.after(&ocs(extrusion(e))).after(&local);
                    let ents2: Vec<Ent> = bents.into_iter().collect();
                    // Block entities live in the block's own list; run them with the combined transform.
                    self.run_owned(&ents2, &total, &layer, depth + 1);
                }
                "LINE" | "TEXT" | "MTEXT" if plan => {}
                k => self.miss(k.to_string()),
            }
            i += 1;
        }
    }

    fn run_owned(&mut self, ents: &[Ent], xf: &Xf, layer: &str, depth: usize) { self.run(ents, xf, Some(layer), depth); }

    /// A closed polyline: a flat horizontal one is a footprint, a tilted one a face.
    fn closed(&mut self, layer: String, pts: Vec<V3>, thick: f64) {
        let n = mesh::normal(&pts);
        if n[2].abs() > 0.999 && pts.iter().all(|p| (p[2] - pts[0][2]).abs() < 1e-6) {
            self.footprints.push((layer, pts.iter().map(|p| [p[0], p[1]]).collect(), pts[0][2], thick));
        } else {
            let mut fs = vec![];
            push_poly(&mut fs, pts);
            self.meshes.entry(layer).or_default().extend(fs);
        }
    }
}

pub fn import(bytes: &[u8], name: &str, options: &Value) -> Result<Imported, String> {
    if bytes.starts_with(super::binary::SENTINEL) {
        let ascii = super::binary::to_ascii(bytes)?;
        let mut imported = import(ascii.as_bytes(), name, options)?;
        imported.fidelity.note("binary DXF read through its group-code table");
        return Ok(imported);
    }
    let text = String::from_utf8_lossy(bytes);
    let lines: Vec<&str> = text.lines().collect();
    if lines.len() < 2 { return Err("empty DXF".into()); }
    let pairs: Vec<(i32, &str)> = lines.as_chunks::<2>().0.iter().map(|c| (c[0].trim().parse().unwrap_or(-1), c[1].trim())).collect();
    let mut fid = Fidelity::new(Format::Dxf, "import");
    fid.axes = "x, y, z as in the drawing (z up)".into();
    let default_h = options.get("default_height").and_then(Value::as_f64).unwrap_or(3.0);
    let mut scale = options.get("unit_scale").and_then(Value::as_f64);
    let mut version = String::new();
    for (i, (c, v)) in pairs.iter().enumerate() {
        if *c == 9 && *v == "$INSUNITS" { if let Some((70, u)) = pairs.get(i + 1) { if scale.is_none() { scale = unit_scale(u.parse().unwrap_or(0)); } } }
        if *c == 9 && *v == "$ACADVER" { if let Some((1, a)) = pairs.get(i + 1) { version = a.to_string(); } }
    }
    let sc = scale.unwrap_or(1.0);
    if sc != 1.0 { fid.note(format!("drawing units scaled by {sc} to metres")); }
    if version.starts_with("AC10") && version.as_str() > "AC1009" { fid.note(format!("DXF {version} (R2000 or newer) read as ASCII entities; proxy and ACIS solids are not read")); }
    let section = |name: &str| -> Option<&[(i32, &str)]> {
        let a = pairs.iter().position(|(c, v)| *c == 2 && *v == name)?;
        let b = pairs[a..].iter().position(|(c, v)| *c == 0 && *v == "ENDSEC").map_or(pairs.len(), |k| a + k);
        Some(&pairs[a + 1..b])
    };
    let ent_pairs = section("ENTITIES").ok_or("no ENTITIES section")?;
    let ents = entities(ent_pairs);
    let mut blocks: HashMap<String, (V3, Vec<Ent>)> = HashMap::new();
    if let Some(bp) = section("BLOCKS") {
        let all = entities(bp);
        let mut cur: Option<(String, V3, Vec<Ent>)> = None;
        for en in all {
            match en.0 {
                "BLOCK" => cur = Some((text_of(&en.1, 2), [num(&en.1, 10).unwrap_or(0.0), num(&en.1, 20).unwrap_or(0.0), num(&en.1, 30).unwrap_or(0.0)], vec![])),
                "ENDBLK" => { if let Some((n, b, v)) = cur.take() { blocks.insert(n, (b, v)); } }
                _ => { if let Some(c) = cur.as_mut() { c.2.push(en); } }
            }
        }
    }
    let mut cx = Ctx { sc, blocks, meshes: BTreeMap::new(), footprints: vec![], other: BTreeMap::new(), notes: vec![] };
    cx.run(&ents, &Xf::id(), None, 0);
    let Ctx { meshes, footprints, mut other, notes, .. } = cx;
    for n in notes { fid.note(n); }
    let mut imp = Imported::default();
    let mut used = HashSet::new();
    for (layer, faces) in meshes {
        if faces.is_empty() { continue; }
        let (id, ext) = match layer.strip_prefix("SC3D_").and_then(|r| r.rsplit_once('_')) { Some((id, _role)) => (id.to_string(), layer.clone()), None => (super::super::sanitize(&layer), layer.clone()) };
        fid.triangles += faces.iter().map(|f| f.outer.len() - 2).sum::<usize>();
        if let Some(o) = imp.objects.iter_mut().find(|o| o.id == id) { if let Kind::Mesh { faces: fs, .. } = &mut o.kind { fs.extend(faces); continue; } }
        used.insert(id.clone());
        imp.objects.push(super::super::mesh_object(id.clone(), id, name, Format::Dxf, ext, faces, 1.0, "imported"));
    }
    for (k, (layer, pts, z, thick)) in footprints.into_iter().enumerate() {
        if solarcraft_geometry::poly::ring_area(&pts).abs() < 0.5 { *other.entry("closed polylines under 0.5 m²".into()).or_default() += 1; continue; }
        let h = if thick > 0.0 { thick } else { default_h };
        if thick <= 0.0 { fid.note(format!("closed polylines without thickness became flat-roofed buildings {default_h} m high; adjust heights and roofs")); }
        let mut id = format!("dxf-fp-{}", k + 1);
        while !used.insert(id.clone()) { id.push('_'); }
        imp.objects.push(Object { id: id.clone(), name: format!("{layer} footprint {}", k + 1), layer: "imported".into(), kind: Kind::Building { footprint: pts, base_z: z, eave_height: h, roof: Roof::Flat, openings: vec![] }, hidden: false, properties: Default::default(), source: Some(Source { format: "dxf".into(), file: name.into(), external_id: format!("{layer}#{}", k + 1), local_geometry: false }) });
    }
    for (k, n) in other { fid.lost(format!("{n} × {k}")); }
    fid.georeference = "none (DXF has no georeference); the scene keeps its own".into();
    imp.fidelity = fid;
    Ok(imp)
}

fn text_of(e: &[(i32, &str)], code: i32) -> String { text(e, code).unwrap_or("").to_string() }
