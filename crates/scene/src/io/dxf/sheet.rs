// SPDX-License-Identifier: GPL-3.0-or-later
//! Dimensioned DXF sheet (LAY-018): paper frame, title block and dimensions around the roof plan.
//!
//! Dimensions are written as LINE + TEXT groups (two extension lines, a dimension line with 45 degree
//! ticks and the value as text on the line), each grouped in its own BLOCK and placed with one INSERT, so a
//! CAD user selects, moves and deletes a dimension as one object. They are not DIMENSION entities: in R12
//! a DIMENSION needs an anonymous geometry block that the CAD program regenerates, and the groups
//! avoid any dependence on dimension-style variables. The value is the plan length in metres at drawing
//! time; it does not follow later geometry edits.
//!
//! Dimensioned: every footprint edge of 0.5 m or more (outside the building), the extent of each module field
//! (width and depth in plan), and the setbacks from the module field to the roof outline on its four sides.
use super::W;
use crate::mesh::Role;
use crate::{Kind, Scene, P2, V3};
use serde::{Deserialize, Serialize};
use solarcraft_geometry::poly::ring_area;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SheetOptions {
    /// `A4`, `A3`, `A2`, `A1` or `A0` (landscape). Default A3.
    #[serde(default = "paper")]
    pub paper: String,
    /// Scale denominator (100 = 1:100); default: the smallest standard scale that fits.
    #[serde(default)]
    pub scale: Option<f64>,
    #[serde(default)]
    pub project: String,
    #[serde(default = "title")]
    pub title: String,
    #[serde(default)]
    pub author: String,
    /// Printed as given; no date is added when empty (exports stay byte-identical).
    #[serde(default)]
    pub date: String,
}
fn paper() -> String { "A3".into() }
fn title() -> String { "Roof plan with dimensions".into() }
impl Default for SheetOptions { fn default() -> Self { SheetOptions { paper: paper(), scale: None, project: String::new(), title: title(), author: String::new(), date: String::new() } } }

pub fn paper_mm(name: &str) -> Option<(f64, f64)> {
    Some(match name.to_ascii_uppercase().as_str() { "A4" => (297.0, 210.0), "A3" => (420.0, 297.0), "A2" => (594.0, 420.0), "A1" => (841.0, 594.0), "A0" => (1189.0, 841.0), _ => return None })
}

const SCALES: [f64; 21] = [1.0, 2.0, 5.0, 10.0, 20.0, 25.0, 50.0, 75.0, 100.0, 125.0, 150.0, 200.0, 250.0, 300.0, 400.0, 500.0, 750.0, 1000.0, 1500.0, 2000.0, 5000.0];

pub struct Sheet {
    pub layers: Vec<(String, i32)>,
    pub blocks: String,
    pub entities: String,
    pub extent: ([f64; 2], [f64; 2]),
    pub scale: f64,
    pub dimensions: usize,
}

struct Dim { a: P2, b: P2, offset: f64 }

fn plan_extent(s: &Scene) -> Option<([f64; 2], [f64; 2])> {
    let mut pts: Vec<P2> = vec![];
    for o in &s.objects { if let Kind::Building { footprint, .. } = &o.kind { pts.extend(footprint.iter().copied()); } }
    for f in &s.fields { for m in &f.modules { pts.extend(m.corners.iter().map(|c| [c[0], c[1]])); } }
    if pts.is_empty() { pts = s.faces().iter().filter(|f| f.role != Role::Terrain).flat_map(|f| f.outer.iter().map(|p| [p[0], p[1]])).collect(); }
    if pts.is_empty() { return None; }
    let (mut lo, mut hi) = ([f64::MAX; 2], [f64::MIN; 2]);
    for p in &pts { for k in 0..2 { lo[k] = lo[k].min(p[k]); hi[k] = hi[k].max(p[k]); } }
    Some((lo, hi))
}

pub fn build(s: &Scene, o: &SheetOptions) -> Result<Sheet, String> {
    let (pw, ph) = paper_mm(&o.paper).ok_or_else(|| format!("paper '{}' is not A4, A3, A2, A1 or A0", o.paper))?;
    let (lo, hi) = plan_extent(s).ok_or("the scene has nothing to draw")?;
    // Dimensions: footprint edges, field extents, setbacks.
    let mut dims: Vec<Dim> = vec![];
    for ob in &s.objects {
        let Kind::Building { footprint, .. } = &ob.kind else { continue };
        let ccw = ring_area(footprint) >= 0.0;
        let n = footprint.len();
        for i in 0..n {
            let (a, b) = (footprint[i], footprint[(i + 1) % n]);
            let len = (b[0] - a[0]).hypot(b[1] - a[1]);
            if len < 0.5 { continue; }
            // Outward side: right of a CCW edge.
            dims.push(Dim { a, b, offset: if ccw { -1.0 } else { 1.0 } });
        }
    }
    for f in &s.fields {
        if f.modules.is_empty() { continue; }
        let pts: Vec<P2> = f.modules.iter().flat_map(|m| m.corners.iter().map(|c| [c[0], c[1]])).collect();
        let (mut l, mut h) = ([f64::MAX; 2], [f64::MIN; 2]);
        for p in &pts { for k in 0..2 { l[k] = l[k].min(p[k]); h[k] = h[k].max(p[k]); } }
        // Field extents (inside the field's box, offset to the inside so they do not collide with the footprint dimensions).
        dims.push(Dim { a: [l[0], h[1]], b: [h[0], h[1]], offset: 2.0 });
        dims.push(Dim { a: [l[0], l[1]], b: [l[0], h[1]], offset: 2.0 });
        // Setbacks to the roof outline on the four sides, measured at the middle of the field.
        if let Some(face) = f.mount.face().and_then(|id| s.faces().into_iter().find(|x| x.id == id)) {
            let outline: Vec<P2> = face.outer.iter().map(|p| [p[0], p[1]]).collect();
            let mid = [(l[0] + h[0]) / 2.0, (l[1] + h[1]) / 2.0];
            for (from, dir) in [([l[0], mid[1]], [-1.0, 0.0]), ([h[0], mid[1]], [1.0, 0.0]), ([mid[0], l[1]], [0.0, -1.0]), ([mid[0], h[1]], [0.0, 1.0])] {
                if let Some(d) = ray_to_outline(from, dir, &outline).filter(|d| *d > 0.05) {
                    let to = [from[0] + dir[0] * d, from[1] + dir[1] * d];
                    // Drawn on the measured line itself (no offset).
                    dims.push(Dim { a: from, b: to, offset: 0.0 });
                }
            }
        }
    }
    // Layout: scale and position.
    let (margin, title_h, pad) = (10.0, 55.0, 35.0);
    let (rw, rh) = (pw - 2.0 * margin - 20.0, ph - 2.0 * margin - title_h);
    let (w, h) = (hi[0] - lo[0], hi[1] - lo[1]);
    let scale = match o.scale {
        Some(sc) if sc >= 1.0 && sc.is_finite() => sc,
        Some(_) => return Err("scale must be a denominator of at least 1".into()),
        None => SCALES.iter().copied().find(|sc| w / sc * 1000.0 + 2.0 * pad <= rw && h / sc * 1000.0 + 2.0 * pad <= rh).unwrap_or(10_000.0),
    };
    let m = scale / 1000.0; // metres per paper millimetre
    let centre = [(lo[0] + hi[0]) / 2.0, (lo[1] + hi[1]) / 2.0];
    // Paper origin (lower-left corner) in model coordinates; drawing region centre = plan centre.
    let region_c = [(margin + 20.0 + rw / 2.0), (margin + title_h + rh / 2.0)];
    let origin = [centre[0] - region_c[0] * m, centre[1] - region_c[1] * m];
    let at = |x: f64, y: f64| -> V3 { [origin[0] + x * m, origin[1] + y * m, 0.0] };
    let mut blocks = W { s: String::new(), fid: Default::default() };
    let mut ents = W { s: String::new(), fid: Default::default() };
    let layer = |name: &str| name.to_string();
    // Frame and title block.
    let rect = |w: &mut W, l: &str, x0: f64, y0: f64, x1: f64, y1: f64| w.poly(l, &[at(x0, y0), at(x1, y0), at(x1, y1), at(x0, y1)], true);
    rect(&mut ents, &layer("SC_SHEET_FRAME"), 0.0, 0.0, pw, ph);
    rect(&mut ents, &layer("SC_SHEET_FRAME"), margin + 20.0, margin, pw - margin, ph - margin);
    let (tx0, ty0, tx1, ty1) = (pw - margin - 180.0, margin, pw - margin, margin + 45.0);
    rect(&mut ents, &layer("SC_SHEET_TITLE"), tx0, ty0, tx1, ty1);
    let rows = [ty0 + 9.0, ty0 + 18.0, ty0 + 27.0, ty0 + 36.0];
    for y in rows { ents.line("SC_SHEET_TITLE", at(tx0, y), at(tx1, y)); }
    ents.line("SC_SHEET_TITLE", at(tx0 + 90.0, ty0), at(tx0 + 90.0, rows[2]));
    let txt = |w: &mut W, x: f64, y: f64, hgt: f64, t: &str| w.text("SC_SHEET_TITLE", at(x, y), hgt * m, 0.0, t);
    txt(&mut ents, tx0 + 2.0, ty1 - 7.0, 3.5, &o.title);
    txt(&mut ents, tx0 + 2.0, rows[2] + 2.5, 2.5, &format!("Project: {}", o.project));
    txt(&mut ents, tx0 + 2.0, rows[1] + 2.5, 2.5, &format!("Scale 1:{}  Paper {}", fmt_scale(scale), o.paper.to_ascii_uppercase()));
    txt(&mut ents, tx0 + 2.0, rows[0] + 2.5, 2.5, &format!("Lat {:.5}  Lon {:.5}  Elev {:.1} m", s.georef.latitude, s.georef.longitude, s.georef.elevation));
    txt(&mut ents, tx0 + 2.0, ty0 + 2.5, 2.5, "All dimensions in metres (plan view)");
    txt(&mut ents, tx0 + 92.0, rows[1] + 2.5, 2.5, &format!("Drawn by: {}", o.author));
    txt(&mut ents, tx0 + 92.0, rows[0] + 2.5, 2.5, &format!("Date: {}", o.date));
    txt(&mut ents, tx0 + 92.0, ty0 + 2.5, 2.5, &format!("True north {:.1} deg", s.georef.true_north_deg));
    // North arrow in the frame's upper-right corner (pointing to true north in scene coordinates).
    let (cx, cy) = (pw - margin - 15.0, ph - margin - 25.0);
    let a = (-s.georef.true_north_deg).to_radians();
    let tip = |r: f64, ang: f64| at(cx + r * (a + ang).sin(), cy + r * (a + ang).cos());
    ents.line("SC_SHEET_TITLE", at(cx, cy), tip(12.0, 0.0));
    ents.line("SC_SHEET_TITLE", tip(12.0, 0.0), tip(6.0, 0.3));
    ents.line("SC_SHEET_TITLE", tip(12.0, 0.0), tip(6.0, -0.3));
    ents.text("SC_SHEET_TITLE", tip(15.5, 0.0), 3.0 * m, 0.0, "N");
    // Dimensions.
    let mut count = 0;
    let text_h = 2.5 * m;
    let base_offset = 8.0 * m;
    for d in &dims {
        let len = (d.b[0] - d.a[0]).hypot(d.b[1] - d.a[1]);
        if len < 0.05 { continue; }
        count += 1;
        let name = format!("SCDIM_{count}");
        let u = [(d.b[0] - d.a[0]) / len, (d.b[1] - d.a[1]) / len];
        // Left normal; `offset` sign picks the side, magnitude scales the paper distance (setbacks: 0 -> dimension line on the measured line).
        let nrm = [-u[1], u[0]];
        let dist = if d.offset == 0.0 { 0.0 } else { d.offset.signum() * base_offset * d.offset.abs().max(1.0) };
        let p = |q: P2, t: f64| -> V3 { [q[0] + nrm[0] * t, q[1] + nrm[1] * t, 0.0] };
        let (a2, b2) = (p(d.a, dist), p(d.b, dist));
        blocks.p(0, "BLOCK"); blocks.p(8, "SC_SHEET_DIM"); blocks.p(2, &name); blocks.p(70, 0); blocks.pt(10, [0.0, 0.0, 0.0]); blocks.p(3, &name);
        if dist != 0.0 {
            let (gap, over) = (1.0 * m * dist.signum(), 2.0 * m * dist.signum());
            blocks.line("SC_SHEET_DIM", p(d.a, gap), p(d.a, dist + over));
            blocks.line("SC_SHEET_DIM", p(d.b, gap), p(d.b, dist + over));
        }
        blocks.line("SC_SHEET_DIM", a2, b2);
        let tick = 1.5 * m;
        for q in [a2, b2] {
            let (dx, dy) = ((u[0] + nrm[0]) * tick * std::f64::consts::FRAC_1_SQRT_2, (u[1] + nrm[1]) * tick * std::f64::consts::FRAC_1_SQRT_2);
            blocks.line("SC_SHEET_DIM", [q[0] - dx, q[1] - dy, 0.0], [q[0] + dx, q[1] + dy, 0.0]);
        }
        let mut ang = u[1].atan2(u[0]).to_degrees();
        let flip = ang > 90.0 + 1e-9 || ang <= -90.0 + 1e-9;
        if flip { ang += 180.0; }
        let label = format!("{len:.2} m");
        let mid = [(a2[0] + b2[0]) / 2.0, (a2[1] + b2[1]) / 2.0];
        // Text sits above the line (on the readable side), centred by shifting back half its width.
        let up = { let ar = ang.to_radians(); [-ar.sin(), ar.cos()] };
        let along = { let ar = ang.to_radians(); [ar.cos(), ar.sin()] };
        let half = label.len() as f64 * text_h * 0.3;
        let tp = [mid[0] + up[0] * text_h * 0.4 - along[0] * half, mid[1] + up[1] * text_h * 0.4 - along[1] * half, 0.0];
        blocks.text("SC_SHEET_DIM", tp, text_h, ang, &label);
        blocks.p(0, "ENDBLK"); blocks.p(8, "SC_SHEET_DIM");
        ents.p(0, "INSERT"); ents.p(8, "SC_SHEET_DIM"); ents.p(2, &name); ents.pt(10, [0.0, 0.0, 0.0]);
    }
    let layers = vec![("SC_SHEET_FRAME".to_string(), 7), ("SC_SHEET_TITLE".to_string(), 7), ("SC_SHEET_DIM".to_string(), 3)];
    let extent = (at(0.0, 0.0), at(pw, ph));
    Ok(Sheet { layers, blocks: blocks.s, entities: ents.s, extent: ([extent.0[0], extent.0[1]], [extent.1[0], extent.1[1]]), scale, dimensions: count })
}

fn fmt_scale(s: f64) -> String { if s.fract() == 0.0 { format!("{s:.0}") } else { format!("{s}") } }

/// Distance from `from` along `dir` to the first outline edge (the field lies inside the outline).
fn ray_to_outline(from: P2, dir: P2, outline: &[P2]) -> Option<f64> {
    let n = outline.len();
    let mut best: Option<f64> = None;
    for i in 0..n {
        let (a, b) = (outline[i], outline[(i + 1) % n]);
        let e = [b[0] - a[0], b[1] - a[1]];
        let den = dir[0] * e[1] - dir[1] * e[0];
        if den.abs() < 1e-12 { continue; }
        let w = [a[0] - from[0], a[1] - from[1]];
        let t = (w[0] * e[1] - w[1] * e[0]) / den;
        let u = (w[0] * dir[1] - w[1] * dir[0]) / den;
        if t > 1e-9 && (0.0..=1.0).contains(&u) && best.is_none_or(|x| t < x) { best = Some(t); }
    }
    best
}
