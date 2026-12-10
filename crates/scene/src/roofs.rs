// SPDX-License-Identifier: GPL-3.0-or-later
//! Further roof types (LAY-005): barrel (vaulted), mansard, gambrel, hip with
//! unequal slopes, and L-/T-shaped composite buildings (two gable wings joined
//! by valleys). Every generator returns closed, outward-wound solids whose
//! roof faces are `roof-0…` in a fixed order, so module fields keep their
//! carrier face across edits.
//!
//! All generators work in a local frame (x along the ridge, y across it, z up)
//! and map to the scene with [`Local::at`]; vertices shared between faces are
//! computed once, so the solids weld without gaps.
use crate::mesh::{Face, Role};
use crate::{Roof, P2, V3};

/// Local frame of a rectangle or wing: world = o + x·e1 + y·e2.
struct Local { o: P2, e1: P2, e2: P2 }

impl Local {
    fn at(&self, x: f64, y: f64, z: f64) -> V3 {
        [self.o[0] + self.e1[0] * x + self.e2[0] * y, self.o[1] + self.e1[1] * x + self.e2[1] * y, z]
    }
}

fn len(a: P2, b: P2) -> f64 { (b[0] - a[0]).hypot(b[1] - a[1]) }

fn face(id: &str, suffix: &str, role: Role, outer: Vec<V3>) -> Face {
    Face { id: format!("{id}/{suffix}"), object: id.into(), role, outer, holes: vec![], opacity: 1.0 }
}

/// Local frame of a counter-clockwise rectangle; x runs along the first edge
/// (or the longer one with `longer`). Returns the frame and the extents.
fn rect(fp: &[P2], longer: bool) -> Option<(Local, f64, f64)> {
    if fp.len() != 4 { return None; }
    let mut p = fp.to_vec();
    if longer && len(p[1], p[2]) > len(p[0], p[1]) { p.rotate_left(1); }
    let (la, lb) = (len(p[0], p[1]), len(p[1], p[2]));
    if la < 1e-9 || lb < 1e-9 { return None; }
    let e1 = [(p[1][0] - p[0][0]) / la, (p[1][1] - p[0][1]) / la];
    Some((Local { o: p[0], e1, e2: [-e1[1], e1[0]] }, la, lb))
}

/// Pitch angles (degrees) a roof type uses, for range checks.
pub fn pitches(roof: &Roof) -> Vec<f64> {
    match *roof {
        Roof::Flat | Roof::Barrel { .. } => vec![],
        Roof::Shed { pitch_deg, .. } | Roof::Gable { pitch_deg } | Roof::Hip { pitch_deg } | Roof::HipWithSetback { pitch_deg, .. } => vec![pitch_deg],
        Roof::Mansard { lower_pitch_deg, upper_pitch_deg, .. } | Roof::Gambrel { lower_pitch_deg, upper_pitch_deg, .. } => vec![lower_pitch_deg, upper_pitch_deg],
        Roof::HipUneven { front_pitch_deg, back_pitch_deg, end_pitch_deg } => vec![front_pitch_deg, back_pitch_deg, end_pitch_deg],
        Roof::Cross { pitch_deg, cross_pitch_deg } => vec![pitch_deg, cross_pitch_deg],
    }
}

/// Footprint requirement of the new roof types: a rectangle, except `Cross` (L or T).
pub fn needs_rectangle(roof: &Roof) -> bool {
    matches!(roof, Roof::Barrel { .. } | Roof::Mansard { .. } | Roof::Gambrel { .. } | Roof::HipUneven { .. })
}

/// Shape check beyond the pitch range; `Err` carries the user-facing reason.
pub fn validate(fp: &[P2], roof: &Roof) -> Result<(), String> {
    let t = |d: f64| d.to_radians().tan();
    match *roof {
        Roof::Barrel { rise_m, segments } => {
            let (_, _, lb) = rect(&crate::mesh::ccw_pub(fp), false).ok_or("barrel roofs need a rectangular footprint")?;
            if !(0.05..=lb / 2.0 + 1e-9).contains(&rise_m) { return Err(format!("barrel rise must be between 0.05 m and half the span ({:.2} m)", lb / 2.0)); }
            if !(2..=64).contains(&segments) { return Err("barrel roofs use 2–64 segments".into()); }
        }
        Roof::Mansard { lower_pitch_deg, upper_pitch_deg, lower_run_m } => {
            let (_, la, lb) = rect(&crate::mesh::ccw_pub(fp), false).ok_or("mansard roofs need a rectangular footprint")?;
            if lower_pitch_deg <= upper_pitch_deg || upper_pitch_deg <= 0.0 { return Err("a mansard needs a steeper lower slope than the upper slope, both above 0°".into()); }
            if lower_run_m <= 0.0 || 2.0 * lower_run_m >= la.min(lb) - 0.05 { return Err("the mansard's lower slope must leave an upper roof (run < half the shorter side)".into()); }
        }
        Roof::Gambrel { lower_pitch_deg, upper_pitch_deg, lower_run_m } => {
            let (_, _, lb) = rect(&crate::mesh::ccw_pub(fp), false).ok_or("gambrel roofs need a rectangular footprint")?;
            if lower_pitch_deg <= upper_pitch_deg || upper_pitch_deg <= 0.0 { return Err("a gambrel needs a steeper lower slope than the upper slope, both above 0°".into()); }
            if lower_run_m <= 0.0 || 2.0 * lower_run_m >= lb - 0.05 { return Err("the gambrel's lower slope must stop before the ridge (run < half the span)".into()); }
        }
        Roof::HipUneven { front_pitch_deg, back_pitch_deg, end_pitch_deg } => {
            let (_, la, lb) = rect(&crate::mesh::ccw_pub(fp), true).ok_or("hip roofs need a rectangular footprint")?;
            if [front_pitch_deg, back_pitch_deg, end_pitch_deg].iter().any(|p| *p <= 0.0) { return Err("hip pitches must be above 0°".into()); }
            let (tf, tb) = (t(front_pitch_deg), t(back_pitch_deg));
            let rise = lb * tf * tb / (tf + tb);
            if 2.0 * rise / t(end_pitch_deg) >= la - 0.05 { return Err("the end slopes are too shallow for this length: the hips would cross before the ridge".into()); }
        }
        Roof::Cross { pitch_deg, cross_pitch_deg } => {
            if pitch_deg <= 0.0 || cross_pitch_deg <= 0.0 { return Err("cross-wing pitches must be above 0°".into()); }
            let g = Cross::decompose(fp).ok_or("an L- or T-shaped footprint (right angles, a narrower cross wing) is needed")?;
            if g.apex_y(t(pitch_deg), t(cross_pitch_deg)) >= g.wa / 2.0 - 0.02 {
                return Err("the cross wing's ridge must stay below the main ridge (narrower wing or shallower pitch)".into());
            }
        }
        _ => {}
    }
    Ok(())
}

/// Faces of a building with one of the roof types of this module, over the counter-clockwise footprint.
pub fn build(id: &str, fp: &[P2], base: f64, eave: f64, roof: &Roof, out: &mut Vec<Face>) -> bool {
    match *roof {
        Roof::Barrel { rise_m, segments } => barrel(id, fp, base, eave, rise_m, segments, out),
        Roof::Gambrel { lower_pitch_deg, upper_pitch_deg, lower_run_m } => gambrel(id, fp, base, eave, lower_pitch_deg, upper_pitch_deg, lower_run_m, out),
        Roof::Mansard { lower_pitch_deg, upper_pitch_deg, lower_run_m } => mansard(id, fp, base, eave, lower_pitch_deg, upper_pitch_deg, lower_run_m, out),
        Roof::HipUneven { front_pitch_deg, back_pitch_deg, end_pitch_deg } => hip_uneven(id, fp, base, eave, front_pitch_deg, back_pitch_deg, end_pitch_deg, out),
        Roof::Cross { pitch_deg, cross_pitch_deg } => cross(id, fp, base, eave, pitch_deg, cross_pitch_deg, out),
        _ => None,
    }.is_some()
}

/// Four flat-topped walls and the floor of a rectangle.
fn box_walls(id: &str, l: &Local, la: f64, lb: f64, base: f64, top: f64, out: &mut Vec<Face>) {
    let c = [(0.0, 0.0), (la, 0.0), (la, lb), (0.0, lb)];
    for i in 0..4 {
        let (a, b) = (c[i], c[(i + 1) % 4]);
        out.push(face(id, &format!("wall-{i}"), Role::Wall, vec![l.at(a.0, a.1, base), l.at(b.0, b.1, base), l.at(b.0, b.1, top), l.at(a.0, a.1, top)]));
    }
    out.push(face(id, "floor", Role::Floor, c.iter().rev().map(|p| l.at(p.0, p.1, base)).collect()));
}

/// Roof extruded along x from a cross-section `profile` of (y, height above eave),
/// from y = 0 to y = lb; one roof face per profile segment, gable-end walls follow the profile.
fn extruded(id: &str, l: &Local, la: f64, lb: f64, base: f64, eave: f64, profile: &[(f64, f64)], out: &mut Vec<Face>) {
    let top = base + eave;
    let n = profile.len();
    let c = [(0.0, 0.0), (la, 0.0), (la, lb), (0.0, lb)];
    let at = |x: f64, (y, h): (f64, f64)| l.at(x, y, top + h);
    for i in [0, 2] {
        let (a, b) = (c[i], c[i + 1]);
        out.push(face(id, &format!("wall-{i}"), Role::Wall, vec![l.at(a.0, a.1, base), l.at(b.0, b.1, base), l.at(b.0, b.1, top), l.at(a.0, a.1, top)]));
    }
    // x = la end: profile from y = lb down to y = 0; x = 0 end: from y = 0 up to y = lb.
    let mut w1 = vec![l.at(la, 0.0, base), l.at(la, lb, base)];
    w1.extend(profile.iter().rev().map(|p| at(la, *p)));
    out.insert(out.len() - 1, face(id, "wall-1", Role::Wall, w1));
    let mut w3 = vec![l.at(0.0, lb, base), l.at(0.0, 0.0, base)];
    w3.extend(profile.iter().map(|p| at(0.0, *p)));
    out.push(face(id, "wall-3", Role::Wall, w3));
    out.push(face(id, "floor", Role::Floor, c.iter().rev().map(|p| l.at(p.0, p.1, base)).collect()));
    for k in 0..n - 1 {
        out.push(face(id, &format!("roof-{k}"), Role::Roof, vec![at(0.0, profile[k]), at(la, profile[k]), at(la, profile[k + 1]), at(0.0, profile[k + 1])]));
    }
}

fn barrel(id: &str, fp: &[P2], base: f64, eave: f64, rise: f64, segments: u32, out: &mut Vec<Face>) -> Option<()> {
    let (l, la, lb) = rect(fp, false)?;
    // Circular arc through the eave corners with sagitta `rise`.
    let r = (lb * lb / 4.0 + rise * rise) / (2.0 * rise);
    let alpha = (lb / 2.0 / r).clamp(-1.0, 1.0).asin();
    let alpha = if rise > r { std::f64::consts::PI - alpha } else { alpha };
    let n = segments as usize;
    let profile: Vec<(f64, f64)> = (0..=n).map(|j| {
        if j == 0 { return (0.0, 0.0); }
        if j == n { return (lb, 0.0); }
        let phi = -alpha + 2.0 * alpha * j as f64 / n as f64;
        (lb / 2.0 + r * phi.sin(), rise - r + r * phi.cos())
    }).collect();
    extruded(id, &l, la, lb, base, eave, &profile, out);
    Some(())
}

fn gambrel(id: &str, fp: &[P2], base: f64, eave: f64, lower: f64, upper: f64, run: f64, out: &mut Vec<Face>) -> Option<()> {
    let (l, la, lb) = rect(fp, false)?;
    let z1 = run * lower.to_radians().tan();
    let z2 = z1 + (lb / 2.0 - run) * upper.to_radians().tan();
    extruded(id, &l, la, lb, base, eave, &[(0.0, 0.0), (run, z1), (lb / 2.0, z2), (lb - run, z1), (lb, 0.0)], out);
    Some(())
}

/// Hip over a counter-clockwise ring of equal height: faces `roof-{start}…`, ridge along the longer side.
fn hip_top(id: &str, start: usize, ring: [V3; 4], pitch_deg: f64, out: &mut Vec<Face>) {
    let mut p = ring;
    let d = |a: V3, b: V3| (b[0] - a[0]).hypot(b[1] - a[1]);
    if d(p[1], p[2]) > d(p[0], p[1]) { p.rotate_left(1); }
    let (la, lb) = (d(p[0], p[1]), d(p[1], p[2]));
    let h = p[0][2] + lb / 2.0 * pitch_deg.to_radians().tan();
    let mid = |a: V3, b: V3| [(a[0] + b[0]) / 2.0, (a[1] + b[1]) / 2.0];
    let (m03, m12) = (mid(p[0], p[3]), mid(p[1], p[2]));
    let ua = [(p[1][0] - p[0][0]) / la, (p[1][1] - p[0][1]) / la];
    let r0 = [m03[0] + ua[0] * lb / 2.0, m03[1] + ua[1] * lb / 2.0, h];
    let r1 = [m12[0] - ua[0] * lb / 2.0, m12[1] - ua[1] * lb / 2.0, h];
    let f = |k: usize, ring: Vec<V3>| face(id, &format!("roof-{}", start + k), Role::Roof, ring);
    if (la - lb).abs() < 1e-9 {
        out.extend([f(0, vec![p[0], p[1], r0]), f(1, vec![p[1], p[2], r0]), f(2, vec![p[2], p[3], r0]), f(3, vec![p[3], p[0], r0])]);
    } else {
        out.extend([f(0, vec![p[0], p[1], r1, r0]), f(1, vec![p[1], p[2], r1]), f(2, vec![p[2], p[3], r0, r1]), f(3, vec![p[3], p[0], r0])]);
    }
}

fn mansard(id: &str, fp: &[P2], base: f64, eave: f64, lower: f64, upper: f64, run: f64, out: &mut Vec<Face>) -> Option<()> {
    let (l, la, lb) = rect(fp, false)?;
    let top = base + eave;
    box_walls(id, &l, la, lb, base, top, out);
    let z1 = top + run * lower.to_radians().tan();
    let outer = [(0.0, 0.0), (la, 0.0), (la, lb), (0.0, lb)];
    let inner = [(run, run), (la - run, run), (la - run, lb - run), (run, lb - run)];
    for i in 0..4 {
        let j = (i + 1) % 4;
        out.push(face(id, &format!("roof-{i}"), Role::Roof, vec![l.at(outer[i].0, outer[i].1, top), l.at(outer[j].0, outer[j].1, top), l.at(inner[j].0, inner[j].1, z1), l.at(inner[i].0, inner[i].1, z1)]));
    }
    hip_top(id, 4, inner.map(|p| l.at(p.0, p.1, z1)), upper, out);
    Some(())
}

fn hip_uneven(id: &str, fp: &[P2], base: f64, eave: f64, front: f64, back: f64, end: f64, out: &mut Vec<Face>) -> Option<()> {
    let (l, la, lb) = rect(fp, true)?;
    let top = base + eave;
    box_walls(id, &l, la, lb, base, top, out);
    let (tf, tb) = (front.to_radians().tan(), back.to_radians().tan());
    // Ridge height and its distance from the front eave where both long slopes meet.
    let y = lb * tb / (tf + tb);
    let rise = y * tf;
    let e = rise / end.to_radians().tan();
    let (r0, r1) = (l.at(e, y, top + rise), l.at(la - e, y, top + rise));
    let c = [l.at(0.0, 0.0, top), l.at(la, 0.0, top), l.at(la, lb, top), l.at(0.0, lb, top)];
    out.push(face(id, "roof-0", Role::Roof, vec![c[0], c[1], r1, r0]));
    out.push(face(id, "roof-1", Role::Roof, vec![c[1], c[2], r1]));
    out.push(face(id, "roof-2", Role::Roof, vec![c[2], c[3], r0, r1]));
    out.push(face(id, "roof-3", Role::Roof, vec![c[3], c[0], r0]));
    Some(())
}

/// L- or T-shaped footprint as a main wing (bar) and a narrower cross wing (stem),
/// in the wing frame: bar x ∈ [0, la], y ∈ [0, wa], ridge along x at y = wa/2;
/// stem x ∈ [x0, x0 + wb], y ∈ [−lb, 0].
struct Cross { o: P2, e1: P2, la: f64, wa: f64, x0: f64, wb: f64, lb: f64 }

impl Cross {
    fn frame(&self) -> Local { Local { o: self.o, e1: self.e1, e2: [-self.e1[1], self.e1[0]] } }

    /// Height of the cross ridge above the eave over the bar's slope: `y` of the valley apex.
    fn apex_y(&self, t_main: f64, t_cross: f64) -> f64 { self.wb / 2.0 * t_cross / t_main }

    fn decompose(fp: &[P2]) -> Option<Cross> {
        let ring = simplify(&crate::mesh::ccw_pub(fp));
        if !matches!(ring.len(), 6 | 8) { return None; }
        let u = { let l = len(ring[0], ring[1]); [(ring[1][0] - ring[0][0]) / l, (ring[1][1] - ring[0][1]) / l] };
        let tol = 1e-6;
        for k in 0..4 {
            // Frame rotated by k quarter turns; local y points to the bar side.
            let mut e1 = u;
            for _ in 0..k { e1 = [-e1[1], e1[0]]; }
            let e2 = [-e1[1], e1[0]];
            let loc: Vec<P2> = ring.iter().map(|p| [(p[0] - ring[0][0]) * e1[0] + (p[1] - ring[0][1]) * e1[1], (p[0] - ring[0][0]) * e2[0] + (p[1] - ring[0][1]) * e2[1]]).collect();
            let (mut ax0, mut ax1, mut by0, mut by1) = (f64::MAX, f64::MIN, f64::MAX, f64::MIN);
            for p in &loc { ax0 = ax0.min(p[0]); ax1 = ax1.max(p[0]); by0 = by0.min(p[1]); by1 = by1.max(p[1]); }
            let mut levels: Vec<f64> = vec![];
            for p in &loc { if !levels.iter().any(|l| (l - p[1]).abs() < tol) { levels.push(p[1]); } }
            if levels.len() != 3 { continue; }
            levels.sort_by(f64::total_cmp);
            let yc = levels[1];
            let bottom: Vec<f64> = loc.iter().filter(|p| (p[1] - by0).abs() < tol).map(|p| p[0]).collect();
            if bottom.len() != 2 { continue; }
            let (x0, x1) = (bottom[0].min(bottom[1]), bottom[0].max(bottom[1]));
            let canon = simplify(&[[ax0, by1], [ax0, yc], [x0, yc], [x0, by0], [x1, by0], [x1, yc], [ax1, yc], [ax1, by1]]);
            let mut canon_ccw = canon.clone();
            if solarcraft_geometry::poly::ring_area(&canon_ccw) < 0.0 { canon_ccw.reverse(); }
            let same = canon_ccw.len() == loc.len() && loc.iter().all(|p| canon_ccw.iter().any(|q| (q[0] - p[0]).abs() < tol && (q[1] - p[1]).abs() < tol));
            if !same { continue; }
            let (la, wa, wb, lb) = (ax1 - ax0, by1 - yc, x1 - x0, yc - by0);
            if wb >= wa - 1e-6 || lb < 1e-6 || wb < 1e-6 { continue; }
            return Some(Cross { o: [ring[0][0] + e1[0] * ax0 + e2[0] * yc, ring[0][1] + e1[1] * ax0 + e2[1] * yc], e1, la, wa, x0: x0 - ax0, wb, lb });
        }
        None
    }
}

/// Remove repeated and collinear vertices of a ring.
fn simplify(ring: &[P2]) -> Vec<P2> {
    let mut v: Vec<P2> = vec![];
    for p in ring { if v.last().is_none_or(|q| len(*q, *p) > 1e-9) { v.push(*p); } }
    while v.len() > 1 && len(v[0], v[v.len() - 1]) <= 1e-9 { v.pop(); }
    loop {
        let n = v.len();
        let Some(i) = (0..n).find(|&i| { let (a, b, c) = (v[(i + n - 1) % n], v[i], v[(i + 1) % n]); ((b[0] - a[0]) * (c[1] - b[1]) - (b[1] - a[1]) * (c[0] - b[0])).abs() < 1e-9 * (1.0 + len(a, b) * len(b, c)) }) else { break };
        v.remove(i);
    }
    v
}

fn cross(id: &str, fp: &[P2], base: f64, eave: f64, pitch: f64, cross_pitch: f64, out: &mut Vec<Face>) -> Option<()> {
    let g = Cross::decompose(fp)?;
    let l = g.frame();
    let (tm, tc) = (pitch.to_radians().tan(), cross_pitch.to_radians().tan());
    let top = base + eave;
    let (la, wa, x0, wb, lb) = (g.la, g.wa, g.x0, g.wb, g.lb);
    let xm = x0 + wb / 2.0;
    let yv = g.apex_y(tm, tc);
    let h_main = top + wa / 2.0 * tm;
    let h_cross = top + wb / 2.0 * tc;
    let p = |x: f64, y: f64, z: f64| l.at(x, y, z);
    let mut roofs: Vec<Vec<V3>> = vec![
        // Main wing, ridge side facing +y, then the slope facing −y with the cross wing cut out of it.
        vec![p(la, wa, top), p(0.0, wa, top), p(0.0, wa / 2.0, h_main), p(la, wa / 2.0, h_main)],
        dedupe(vec![p(0.0, 0.0, top), p(x0, 0.0, top), p(xm, yv, h_cross), p(x0 + wb, 0.0, top), p(la, 0.0, top), p(la, wa / 2.0, h_main), p(0.0, wa / 2.0, h_main)]),
        // Cross wing slopes: west (towards −x) and east.
        vec![p(x0, -lb, top), p(xm, -lb, h_cross), p(xm, yv, h_cross), p(x0, 0.0, top)],
        vec![p(xm, -lb, h_cross), p(x0 + wb, -lb, top), p(x0 + wb, 0.0, top), p(xm, yv, h_cross)],
    ];
    // Outward winding seen from above: the first slope runs ccw as listed; flip any that do not.
    for r in &mut roofs { if crate::mesh::normal(r)[2] < 0.0 { r.reverse(); } }
    let mut verts: Vec<V3> = roofs.iter().flatten().copied().collect();
    for (k, r) in roofs.into_iter().enumerate() { out.push(face(id, &format!("roof-{k}"), Role::Roof, r)); }
    // Walls over every footprint edge, their tops following the roof vertices that lie on the edge.
    verts.dedup();
    let world: Vec<P2> = simplify(&crate::mesh::ccw_pub(fp));
    let n = world.len();
    for i in 0..n {
        let (a, b) = (world[i], world[(i + 1) % n]);
        let ab = len(a, b);
        let mut tops: Vec<(f64, V3)> = verts.iter().filter_map(|v| {
            let t = ((v[0] - a[0]) * (b[0] - a[0]) + (v[1] - a[1]) * (b[1] - a[1])) / (ab * ab);
            let on = (-1e-9..=1.0 + 1e-9).contains(&t) && ((v[0] - a[0]) * (b[1] - a[1]) - (v[1] - a[1]) * (b[0] - a[0])).abs() / ab < 1e-6;
            on.then_some((t, *v))
        }).collect();
        tops.sort_by(|x, y| x.0.total_cmp(&y.0));
        tops.dedup_by(|x, y| (x.0 - y.0).abs() < 1e-9);
        let mut ring = vec![[a[0], a[1], base], [b[0], b[1], base]];
        if tops.first().is_none_or(|t| t.0 > 1e-9) { tops.insert(0, (0.0, [a[0], a[1], top])); }
        if tops.last().is_none_or(|t| t.0 < 1.0 - 1e-9) { tops.push((1.0, [b[0], b[1], top])); }
        ring.extend(tops.iter().rev().map(|t| t.1));
        out.push(face(id, &format!("wall-{i}"), Role::Wall, ring));
    }
    out.push(face(id, "floor", Role::Floor, world.iter().rev().map(|q| [q[0], q[1], base]).collect()));
    Some(())
}

fn dedupe(ring: Vec<V3>) -> Vec<V3> {
    let mut v: Vec<V3> = vec![];
    for p in ring { if v.last().is_none_or(|q| crate::mesh::dist(*q, p) > 1e-9) { v.push(p); } }
    while v.len() > 1 && crate::mesh::dist(v[0], v[v.len() - 1]) <= 1e-9 { v.pop(); }
    v
}
