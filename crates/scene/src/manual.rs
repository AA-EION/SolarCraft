// SPDX-License-Identifier: GPL-3.0-or-later
//! Manual editing (LAY-008, LAY-002): add, move and rotate single modules with collision and keep-out
//! checks, select modules by id or rectangle, and move/insert/delete the vertices of a roof outline
//! with validity checks. Every operation is an [`crate::Edit`], so it joins a transaction and its undo step.
//!
//! Module checks (roof mounts): the module, grown by the field's edge setback, lies inside the roof
//! face; it keeps the field's obstacle clearance from roof openings and from objects standing on the
//! face; it does not overlap another module of any field on the face. Rack and ground mounts take the
//! plane and axes of the nearest placed module and are only checked against overlaps.
use crate::mesh::{self, add, cross, dot, norm, scale, sub, Face};
use crate::place::{self, Frame, ModuleField, PlacedModule};
use crate::{Kind, Scene, P2, V3};
use serde::{Deserialize, Serialize};
use solarcraft_geometry::poly::{point_in_ring, ring_area, segments_intersect};

pub type Fail = (&'static str, String);

fn fail<T>(code: &'static str, msg: impl Into<String>) -> Result<T, Fail> { Err((code, msg.into())) }

/// Where a single module goes: its centre in plan, orientation and in-plane rotation.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Spot {
    pub at: P2,
    /// `Some(true)` long side up the slope; default: like the neighbouring modules, else portrait.
    #[serde(default)]
    pub portrait: Option<bool>,
    /// Counter-clockwise (seen from the front) rotation about the module's normal, degrees.
    #[serde(default)]
    pub rotate_deg: f64,
}

struct Plane { origin: V3, u: V3, v: V3, n: V3 }

impl Plane {
    fn z_at(&self, p: P2) -> Option<f64> {
        (self.n[2].abs() > 1e-6).then(|| self.origin[2] - (self.n[0] * (p[0] - self.origin[0]) + self.n[1] * (p[1] - self.origin[1])) / self.n[2])
    }
}

fn rotate_about(axis: V3, v: V3, deg: f64) -> V3 {
    // Rodrigues' rotation formula.
    let (s, c) = deg.to_radians().sin_cos();
    add(add(scale(v, c), scale(cross(axis, v), s)), scale(axis, dot(axis, v) * (1.0 - c)))
}

fn nearest(f: &ModuleField, at: P2) -> Option<&PlacedModule> {
    f.modules.iter().min_by(|a, b| {
        let d = |m: &PlacedModule| { let c = m.center(); (c[0] - at[0]).hypot(c[1] - at[1]) };
        d(a).total_cmp(&d(b))
    })
}

fn module_plane(m: &PlacedModule) -> Plane {
    let u = norm(sub(m.corners[1], m.corners[0]));
    let v = norm(sub(m.corners[3], m.corners[0]));
    Plane { origin: m.corners[0], u, v, n: norm(m.normal) }
}

/// Plane, axes and orientation for a module of field `f` near `at`.
fn plane_for(s: &Scene, f: &ModuleField, at: P2, portrait: Option<bool>) -> Result<(Plane, bool, Option<Face>), Fail> {
    match &f.mount {
        place::Mount::Roof { face, standoff } => {
            let roof = place::roof_face(s, face).map_err(|m| ("NOT_FOUND", m))?;
            let fr = Frame::of(&roof);
            if fr.n[2] < 0.05 { return fail("MODULE_FACE", format!("{face} faces down or is vertical")); }
            let origin = add(fr.o, scale(fr.n, *standoff));
            let portrait = portrait.or_else(|| nearest(f, at).map(|m| m.portrait)).unwrap_or(true);
            Ok((Plane { origin, u: fr.u, v: fr.v, n: fr.n }, portrait, Some(roof)))
        }
        _ => {
            let reference = nearest(f, at).ok_or(("NO_MODULES", format!("{} has no modules; place modules first so the new one can follow their plane", f.id)))?;
            let plane = module_plane(reference);
            let long_along_v = dot(sub(reference.corners[3], reference.corners[0]), sub(reference.corners[3], reference.corners[0])) >= dot(sub(reference.corners[1], reference.corners[0]), sub(reference.corners[1], reference.corners[0]));
            Ok((plane, portrait.unwrap_or(long_along_v), None))
        }
    }
}

fn corners_at(plane: &Plane, f: &ModuleField, centre: P2, portrait: bool, rotate_deg: f64) -> Result<[V3; 4], Fail> {
    let z = plane.z_at(centre).ok_or(("MODULE_FACE", "the module plane is vertical".to_string()))?;
    let c = [centre[0], centre[1], z];
    let (u, v) = (rotate_about(plane.n, plane.u, rotate_deg), rotate_about(plane.n, plane.v, rotate_deg));
    let (a, b) = if portrait { (f.module.width, f.module.length) } else { (f.module.length, f.module.width) };
    let at = |su: f64, sv: f64| add(c, add(scale(u, su * a / 2.0), scale(v, sv * b / 2.0)));
    Ok([at(-1.0, -1.0), at(1.0, -1.0), at(1.0, 1.0), at(-1.0, 1.0)])
}

fn inflate(r: [P2; 4], by: f64) -> [P2; 4] {
    let c = [(r[0][0] + r[2][0]) / 2.0, (r[0][1] + r[2][1]) / 2.0];
    // Offset each side by `by`: scale the half-extents along the rectangle's own axes.
    let (e0, e1) = ([r[1][0] - r[0][0], r[1][1] - r[0][1]], [r[3][0] - r[0][0], r[3][1] - r[0][1]]);
    let (l0, l1) = (e0[0].hypot(e0[1]).max(1e-12), e1[0].hypot(e1[1]).max(1e-12));
    let (u0, u1) = ([e0[0] / l0, e0[1] / l0], [e1[0] / l1, e1[1] / l1]);
    let at = |s0: f64, s1: f64| [c[0] + u0[0] * s0 * (l0 / 2.0 + by) + u1[0] * s1 * (l1 / 2.0 + by), c[1] + u0[1] * s0 * (l0 / 2.0 + by) + u1[1] * s1 * (l1 / 2.0 + by)];
    [at(-1.0, -1.0), at(1.0, -1.0), at(1.0, 1.0), at(-1.0, 1.0)]
}

fn edges_cross(a: &[P2], b: &[P2]) -> bool {
    (0..a.len()).any(|i| (0..b.len()).any(|j| segments_intersect(a[i], a[(i + 1) % a.len()], b[j], b[(j + 1) % b.len()])))
}

fn polys_overlap(a: &[P2], b: &[P2]) -> bool {
    a.iter().any(|p| point_in_ring(*p, b)) || b.iter().any(|p| point_in_ring(*p, a)) || edges_cross(a, b)
}

/// Separating-axis test for two convex quads, shrunk by `eps` so that touching modules do not overlap.
fn quads_overlap(a: &[P2; 4], b: &[P2; 4], eps: f64) -> bool {
    let shrink = |q: &[P2; 4]| inflate(*q, -eps);
    let (a, b) = (shrink(a), shrink(b));
    for q in [&a, &b] {
        for i in 0..4 {
            let (p0, p1) = (q[i], q[(i + 1) % 4]);
            let axis = [-(p1[1] - p0[1]), p1[0] - p0[0]];
            let proj = |r: &[P2; 4]| r.iter().fold((f64::MAX, f64::MIN), |(lo, hi), p| { let d = p[0] * axis[0] + p[1] * axis[1]; (lo.min(d), hi.max(d)) });
            let (pa, pb) = (proj(&a), proj(&b));
            if pa.1 < pb.0 || pb.1 < pa.0 { return false; }
        }
    }
    true
}

fn plan(c: &[V3; 4]) -> [P2; 4] { c.map(|p| [p[0], p[1]]) }

/// Check a candidate module (corners) of field `fi` against the face and the other modules; `skip` excludes the module being moved.
fn check_module(s: &Scene, fi: usize, corners: &[V3; 4], roof: Option<&Face>, skip: Option<&str>) -> Result<(), Fail> {
    let f = &s.fields[fi];
    if let Some(roof) = roof {
        let fr = Frame::of(roof);
        let rect: [P2; 4] = corners.map(|c| fr.to2(c));
        let outline: Vec<P2> = roof.outer.iter().map(|p| fr.to2(*p)).collect();
        let grown = inflate(rect, f.layout.setback.max(0.0));
        if grown.iter().any(|p| !point_in_ring(*p, &outline)) || edges_cross(&grown, &outline) {
            return fail("MODULE_OUTSIDE", format!("the module (with the {} m edge setback) does not fit inside {}", f.layout.setback, roof.id));
        }
        let keep = inflate(rect, f.layout.obstacle_clearance.max(0.0));
        let holes: Vec<Vec<P2>> = roof.holes.iter().map(|h| h.iter().map(|p| fr.to2(*p)).collect()).collect();
        if holes.iter().any(|h| polys_overlap(&keep, h)) { return fail("MODULE_KEEPOUT", format!("the module is within {} m of a roof opening", f.layout.obstacle_clearance)); }
        let ko = place::keepouts(s, roof, &fr);
        if ko.iter().any(|k| k.len() >= 3 && polys_overlap(&keep, k)) { return fail("MODULE_KEEPOUT", format!("the module is within {} m of an object standing on the roof", f.layout.obstacle_clearance)); }
    }
    // Overlap with other modules in the same plane (any field on the same face for roofs, else this field).
    let n = norm(mesh::normal(corners));
    let c0 = corners[0];
    for other in &s.fields {
        let same = other.id == f.id || (roof.is_some() && other.mount.face() == f.mount.face());
        if !same { continue; }
        for m in &other.modules {
            if skip == Some(m.id.as_str()) { continue; }
            if dot(sub(m.corners[0], c0), n).abs() > 0.15 || dot(norm(m.normal), n).abs() < 0.9 { continue; }
            // Compare in the candidate's own plane axes.
            let u = norm(sub(corners[1], corners[0]));
            let v = cross(n, u);
            let to2 = |p: V3| { let d = sub(p, c0); [dot(d, u), dot(d, v)] };
            let (a, b): ([P2; 4], [P2; 4]) = (corners.map(to2), m.corners.map(to2));
            if quads_overlap(&a, &b, 0.002) { return fail("MODULE_OVERLAP", format!("the module overlaps {}", m.id)); }
        }
    }
    Ok(())
}

fn next_index(f: &ModuleField) -> usize { f.next_module_index() }

fn row_col(f: &ModuleField, corners: &[V3; 4], portrait: bool) -> (u32, u32) {
    let centre = scale(corners.iter().fold([0.0; 3], |a, &c| add(a, c)), 0.25);
    let extent = if portrait { f.module.length } else { f.module.width };
    let same_row = f.modules.iter().filter(|m| m.portrait == portrait).filter(|m| {
        // Same row = centres within half a module along the up-slope axis.
        let up = norm(sub(corners[3], corners[0]));
        dot(sub(m.center(), centre), up).abs() < extent / 2.0
    }).collect::<Vec<_>>();
    match same_row.first() {
        Some(m) => (m.row, same_row.iter().map(|x| x.col).max().unwrap_or(0) + 1),
        None => (f.modules.iter().map(|m| m.row).max().map_or(0, |r| r + 1), 0),
    }
}

/// Recompute the string jumper and home-run lengths of a field whose module positions changed.
pub fn refresh_strings(f: &mut ModuleField) {
    let centers: std::collections::HashMap<String, V3> = f.modules.iter().map(|m| (m.id.clone(), m.center())).collect();
    for r in &mut f.strings {
        let pts: Vec<V3> = r.modules.iter().filter_map(|id| centers.get(id).copied()).collect();
        if pts.len() != r.modules.len() || pts.is_empty() { continue; }
        r.jumper_m = pts.windows(2).map(|w| mesh::dist(w[0], w[1])).sum();
        if let Some(inv) = f.inverter_at { r.home_run_m = mesh::dist(pts[0], inv) + mesh::dist(pts[pts.len() - 1], inv); }
    }
}

/// Add one module at `spot`. Strings are cleared (route them again). Returns the new module id.
pub fn add_module(s: &mut Scene, field: &str, spot: &Spot) -> Result<String, Fail> {
    let fi = s.fields.iter().position(|f| f.id == field).ok_or(("NOT_FOUND", format!("no field {field}")))?;
    let (plane, portrait, roof) = plane_for(s, &s.fields[fi], spot.at, spot.portrait)?;
    let corners = corners_at(&plane, &s.fields[fi], spot.at, portrait, spot.rotate_deg)?;
    check_module(s, fi, &corners, roof.as_ref(), None)?;
    let (row, col) = row_col(&s.fields[fi], &corners, portrait);
    let f = &mut s.fields[fi];
    let id = format!("{}/m{:04}", f.id, next_index(f));
    f.modules.push(PlacedModule { id: id.clone(), corners, normal: plane.n, row, col, portrait, string: None });
    f.strings.clear();
    for m in &mut f.modules { m.string = None; }
    Ok(id)
}

/// Move a module (to a plan point, or by a plan offset) and/or rotate it in its plane.
pub fn move_module(s: &mut Scene, field: &str, module: &str, to: Option<P2>, d: P2, rotate_deg: f64) -> Result<(), Fail> {
    let fi = s.fields.iter().position(|f| f.id == field).ok_or(("NOT_FOUND", format!("no field {field}")))?;
    let mi = s.fields[fi].modules.iter().position(|m| m.id == module).ok_or(("NOT_FOUND", format!("no module {module} in {field}")))?;
    let old = s.fields[fi].modules[mi].clone();
    let c = old.center();
    let target = to.unwrap_or([c[0] + d[0], c[1] + d[1]]);
    let (plane, _, roof) = match &s.fields[fi].mount {
        place::Mount::Roof { .. } => {
            let (mut plane, _, roof) = plane_for(s, &s.fields[fi], target, Some(old.portrait))?;
            // Rotation is relative to the module's present direction, so keep its own axes.
            let own = module_plane(&old);
            plane.u = own.u; plane.v = own.v; plane.origin = old.corners[0];
            (plane, old.portrait, roof)
        }
        _ => (module_plane(&old), old.portrait, None),
    };
    // Build with the module's own size and axes (so a module imported at another size keeps it).
    let (su, sv) = (mesh::dist(old.corners[0], old.corners[1]), mesh::dist(old.corners[0], old.corners[3]));
    let z = plane.z_at(target).ok_or(("MODULE_FACE", "the module plane is vertical".to_string()))?;
    let (u, v) = (rotate_about(plane.n, plane.u, rotate_deg), rotate_about(plane.n, plane.v, rotate_deg));
    let ctr = [target[0], target[1], z];
    let at = |a: f64, b: f64| add(ctr, add(scale(u, a * su / 2.0), scale(v, b * sv / 2.0)));
    let corners = [at(-1.0, -1.0), at(1.0, -1.0), at(1.0, 1.0), at(-1.0, 1.0)];
    check_module(s, fi, &corners, roof.as_ref(), Some(module))?;
    let f = &mut s.fields[fi];
    f.modules[mi].corners = corners;
    f.modules[mi].normal = plane.n;
    refresh_strings(f);
    Ok(())
}

/// Result of [`select`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Selected { pub id: String, pub field: String, pub center: V3, pub row: u32, pub col: u32, pub string: Option<u32> }

/// Select modules by id and/or by a plan rectangle `[x0, y0, x1, y1]` (module centre inside, or `intersect`:
/// any part inside). With both, the result is the modules that satisfy both. `field` limits the search.
pub fn select(s: &Scene, ids: &[String], rect: Option<[f64; 4]>, intersect: bool, field: Option<&str>) -> Result<Vec<Selected>, Fail> {
    if let Some(f) = field { if s.field(f).is_none() { return fail("NOT_FOUND", format!("no field {f}")); } }
    for id in ids {
        let known = s.fields.iter().any(|f| f.modules.iter().any(|m| &m.id == id));
        if !known { return fail("NOT_FOUND", format!("no module {id}")); }
    }
    let r = rect.map(|[x0, y0, x1, y1]| [x0.min(x1), y0.min(y1), x0.max(x1), y0.max(y1)]);
    let mut out = vec![];
    for f in s.fields.iter().filter(|f| field.is_none_or(|x| x == f.id)) {
        for m in &f.modules {
            if !ids.is_empty() && !ids.contains(&m.id) { continue; }
            if let Some(r) = r {
                let c = m.center();
                let inside = c[0] >= r[0] && c[0] <= r[2] && c[1] >= r[1] && c[1] <= r[3];
                let hit = inside || (intersect && {
                    let q = plan(&m.corners);
                    let rr = [[r[0], r[1]], [r[2], r[1]], [r[2], r[3]], [r[0], r[3]]];
                    polys_overlap(&q, &rr)
                });
                if !hit { continue; }
            } else if ids.is_empty() { continue; }
            out.push(Selected { id: m.id.clone(), field: f.id.clone(), center: m.center(), row: m.row, col: m.col, string: m.string });
        }
    }
    Ok(out)
}

// ---- roof outline vertices -------------------------------------------------

#[derive(Debug, Clone, Copy)]
pub enum VertexOp { Move(P2), Insert(P2), Delete }

fn rings_fit(fp: &[P2], openings: &[Vec<P2>]) -> bool { openings.iter().all(|o| o.iter().all(|p| point_in_ring(*p, fp))) }

/// Edit one vertex of a building footprint with validity checks, then repair the module fields on it:
/// modules that no longer lie inside their roof face are removed, the others follow the new roof plane.
/// Returns the ids of the touched fields.
pub fn edit_vertex(s: &mut Scene, building: &str, index: usize, op: VertexOp) -> Result<Vec<String>, Fail> {
    let obj = s.object(building).ok_or(("NOT_FOUND", format!("no object {building}")))?;
    let Kind::Building { footprint, roof, openings, .. } = &obj.kind else { return fail("NOT_A_BUILDING", format!("{building} is not a building")) };
    let n = footprint.len();
    let mut fp = footprint.clone();
    match op {
        VertexOp::Move(to) => {
            if index >= n { return fail("INVALID_ARGUMENT", format!("{building} has {n} corners; corner {index} does not exist")); }
            fp[index] = to;
        }
        VertexOp::Insert(at) => {
            if index >= n { return fail("INVALID_ARGUMENT", format!("{building} has {n} corners; there is no edge after corner {index}")); }
            fp.insert(index + 1, at);
        }
        VertexOp::Delete => {
            if index >= n { return fail("INVALID_ARGUMENT", format!("{building} has {n} corners; corner {index} does not exist")); }
            if n <= 3 { return fail("FOOTPRINT", "a footprint needs at least 3 corners"); }
            fp.remove(index);
        }
    }
    if fp.iter().flatten().any(|v| !v.is_finite()) { return fail("FOOTPRINT", "coordinates must be finite"); }
    if (0..fp.len()).any(|i| { let (a, b) = (fp[i], fp[(i + 1) % fp.len()]); (a[0] - b[0]).hypot(a[1] - b[1]) < 0.05 }) { return fail("FOOTPRINT", "two corners are closer than 5 cm"); }
    if ring_area(&fp).abs() < 0.5 { return fail("FOOTPRINT", "the footprint needs at least 0.5 m2 of area"); }
    if !crate::simple_polygon(&fp) { return fail("FOOTPRINT", "the footprint would cross itself"); }
    if (matches!(roof, crate::Roof::Gable { .. } | crate::Roof::Hip { .. } | crate::Roof::HipWithSetback { .. }) || crate::roofs::needs_rectangle(roof)) && !crate::is_rectangle(&fp) {
        return fail("ROOF_SHAPE", "this roof type needs a rectangular footprint; switch the roof to flat or shed first");
    }
    if let Err(why) = crate::roofs::validate(&fp, roof) { return fail("ROOF_SHAPE", why); }
    if !rings_fit(&fp, openings) { return fail("OPENING_OUTSIDE", "a roof opening would fall outside the footprint"); }
    let old_faces: std::collections::HashMap<String, Face> = mesh::faces(obj).into_iter().map(|f| (f.id.clone(), f)).collect();
    let mut updated = obj.clone();
    if let Kind::Building { footprint, .. } = &mut updated.kind { *footprint = fp; }
    if let Some(src) = &mut updated.source { src.local_geometry = true; }
    let new_faces: std::collections::HashMap<String, Face> = mesh::faces(&updated).into_iter().map(|f| (f.id.clone(), f)).collect();
    // Faces that carry fields must survive.
    let mut touched = vec![];
    let mut repaired = vec![];
    for f in &s.fields {
        let Some(face) = f.mount.face().filter(|face| face.split('/').next() == Some(building)) else { continue };
        let Some(new) = new_faces.get(face) else { return fail("FACE_GONE", format!("{} carries field {}; the edit would remove that roof face", face, f.id)) };
        let old = &old_faces[face];
        let (nf, of) = (Frame::of(new), Frame::of(old));
        let (oz, nz) = (mesh::plane_z(&old.outer), mesh::plane_z(&new.outer));
        let outline: Vec<P2> = new.outer.iter().map(|p| [p[0], p[1]]).collect();
        let mut kept = vec![];
        for m in &f.modules {
            let mut m = m.clone();
            let dz = match (&oz, &nz) { (Some(o), Some(nn)) => { let c = m.center(); nn([c[0], c[1]]) - o([c[0], c[1]]) } _ => 0.0 };
            for c in &mut m.corners { c[2] += dz; }
            if (dot(nf.n, of.n) < 0.9999) || m.corners.iter().any(|c| !point_in_ring([c[0], c[1]], &outline)) { continue; }
            kept.push(m);
        }
        repaired.push((f.id.clone(), kept));
    }
    let slot = s.objects.iter_mut().find(|o| o.id == building).unwrap();
    *slot = updated;
    for (fid, kept) in repaired {
        let f = s.fields.iter_mut().find(|f| f.id == fid).unwrap();
        let dropped = kept.len() != f.modules.len();
        f.modules = kept;
        if dropped { f.strings.clear(); for m in &mut f.modules { m.string = None; } } else { refresh_strings(f); }
        if let Some(src) = &mut f.source { src.local_geometry = true; }
        touched.push(fid);
    }
    Ok(touched)
}
