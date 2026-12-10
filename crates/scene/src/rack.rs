// SPDX-License-Identifier: GPL-3.0-or-later
//! Elevated racks on flat roofs (LAY-009): south-facing rows and east-west
//! "tent" (back-to-back) rows, with tilt, row pitch, ballast clearance and edge
//! setback. The row pitch can be computed from a shading-free sun elevation
//! (winter-solstice noon or a user angle): P = D + H / tan(e) for a table of
//! plan depth D and height H, i.e. P = d·sin(e + β) / sin(e) for slope length d.
//! Placed modules carry their true tilt and azimuth, and shade each other
//! through the ordinary scene shading.
use crate::mesh::{self, add, cross, scale, Face};
use crate::place::{hull, ModuleField};
use crate::{Scene, P2, V3};
use serde::{Deserialize, Serialize};
use solarcraft_geometry::layout::Orientation;
use solarcraft_geometry::poly::{point_in_ring, segment_segment_distance};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RackLayout {
    /// Rows of tables facing `azimuth_deg`.
    SouthRows,
    /// Back-to-back pairs: one slope faces `azimuth_deg`, the other the opposite way, meeting at a ridge.
    EastWest,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum RowSpacing {
    /// Row pitch (south rows) or ridge-to-ridge pitch (east-west pairs), metres.
    Fixed { pitch_m: f64 },
    /// No shading at solar noon of the winter solstice (needs the site latitude).
    WinterNoon,
    /// No shading at this sun elevation, degrees.
    SunElevation { deg: f64 },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Rack {
    #[serde(default = "south_rows")]
    pub layout: RackLayout,
    pub tilt_deg: f64,
    /// Facing of the (first) slope, clockwise from north in scene coordinates.
    #[serde(default = "south")]
    pub azimuth_deg: f64,
    #[serde(default = "winter_noon")]
    pub spacing: RowSpacing,
    /// Modules stacked up the slope in one table.
    #[serde(default = "one")]
    pub modules_up: u32,
    /// Height of the lowest module edge above the roof (ballast tray, clearance), metres.
    #[serde(default = "ballast")]
    pub ballast_clearance_m: f64,
    /// Distance kept from every roof edge, metres.
    #[serde(default = "edge")]
    pub edge_setback_m: f64,
    /// Smallest walkway between east-west pairs, metres.
    #[serde(default = "aisle")]
    pub aisle_m: f64,
}

fn south_rows() -> RackLayout { RackLayout::SouthRows }
fn south() -> f64 { 180.0 }
fn winter_noon() -> RowSpacing { RowSpacing::WinterNoon }
fn one() -> u32 { 1 }
fn ballast() -> f64 { 0.15 }
fn edge() -> f64 { 1.0 }
fn aisle() -> f64 { 0.5 }

/// Winter-solstice solar-noon elevation at `latitude`, degrees.
pub fn winter_noon_elevation(latitude: f64) -> f64 { 90.0 - latitude.abs() - 23.44 }

/// Plan depth D and rise H of one table slope of slope length `d` at tilt β.
pub fn table_profile(d: f64, tilt_deg: f64) -> (f64, f64) { (d * tilt_deg.to_radians().cos(), d * tilt_deg.to_radians().sin()) }

/// Row pitch that keeps the next row unshaded at sun elevation `e_deg` (sun in front of the rows).
pub fn shading_free_pitch(plan_depth: f64, rise: f64, e_deg: f64) -> f64 { plan_depth + rise / e_deg.to_radians().tan() }

fn quad_dist_seg(q: &[P2; 4], a: P2, b: P2) -> f64 {
    if point_in_ring(a, q) || point_in_ring(b, q) { return 0.0; }
    (0..4).map(|k| segment_segment_distance(q[k], q[(k + 1) % 4], a, b)).fold(f64::INFINITY, f64::min)
}

fn quad_dist_poly(q: &[P2; 4], poly: &[P2]) -> f64 {
    if q.iter().any(|c| point_in_ring(*c, poly)) { return 0.0; }
    (0..poly.len()).map(|i| quad_dist_seg(q, poly[i], poly[(i + 1) % poly.len()])).fold(f64::INFINITY, f64::min)
}

/// Modules of a rack on one roof face: `(row, corners, normal, portrait)`.
pub fn place(scene: &Scene, f: &ModuleField, roof: &Face, rack: &Rack, keepout_pts: &[Vec<V3>], rule_edge: Option<(f64, f64)>) -> Result<Vec<(u32, u32, [V3; 4], V3, bool)>, String> {
    let n = mesh::normal(&roof.outer);
    if n[2] < 5f64.to_radians().cos() { return Err("elevated racks need a flat roof face (tilt up to 5°)".into()); }
    if !(0.0..=60.0).contains(&rack.tilt_deg) || rack.modules_up == 0 { return Err("rack tilt must be 0–60° with at least one module per table".into()); }
    let zroof = mesh::plane_z(&roof.outer).ok_or("roof face is vertical")?;
    let landscape = f.layout.orientation == Orientation::Landscape;
    let (as_, aw) = if landscape { (f.module.width, f.module.length) } else { (f.module.length, f.module.width) };
    let (gx, gy) = (f.layout.gap_x, f.layout.gap_y);
    let slope = rack.modules_up as f64 * (as_ + gy) - gy;
    let (depth, rise) = table_profile(slope, rack.tilt_deg);
    let ew = rack.layout == RackLayout::EastWest;
    let band = if ew { 2.0 * depth } else { depth };
    let pitch = match rack.spacing {
        RowSpacing::Fixed { pitch_m } => {
            if pitch_m < band - 1e-9 { return Err(format!("row pitch {pitch_m} m is shorter than the rack's plan depth {band:.2} m")); }
            pitch_m
        }
        s => {
            let e = match s { RowSpacing::SunElevation { deg } => deg, _ => winter_noon_elevation(scene.georef.latitude) };
            if !(1.0..=89.0).contains(&e) { return Err(format!("design sun elevation {e:.1}° is outside 1–89°; give a SunElevation or a fixed pitch")); }
            let p = shading_free_pitch(depth, rise, e);
            if ew { p.max(band + rack.aisle_m) } else { p }
        }
    };
    let (tilt, a) = (rack.tilt_deg.to_radians(), rack.azimuth_deg.to_radians());
    let u = [-a.cos(), a.sin(), 0.0];
    let b = [-a.sin(), -a.cos(), 0.0];
    let up = |bb: V3| add(scale(bb, tilt.cos()), [0.0, 0.0, tilt.sin()]);
    let plan: Vec<P2> = roof.outer.iter().map(|p| [p[0], p[1]]).collect();
    let holes: Vec<Vec<P2>> = roof.holes.iter().map(|h| h.iter().map(|p| [p[0], p[1]]).collect()).collect();
    let obstacles: Vec<Vec<P2>> = holes.into_iter().chain(keepout_pts.iter().map(|pts| hull(pts.iter().map(|p| [p[0], p[1]]).collect()))).collect();
    let setback = rule_edge.map_or(rack.edge_setback_m, |(e, _)| e.max(rack.edge_setback_m));
    let clearance = rule_edge.map_or(f.layout.obstacle_clearance, |(_, o)| o);
    let (ru, sb): (Vec<f64>, Vec<f64>) = plan.iter().map(|p| (p[0] * u[0] + p[1] * u[1], p[0] * b[0] + p[1] * b[1])).unzip();
    let (r0, r1) = (ru.iter().cloned().fold(f64::MAX, f64::min), ru.iter().cloned().fold(f64::MIN, f64::max));
    let (s0, s1) = (sb.iter().cloned().fold(f64::MAX, f64::min), sb.iter().cloned().fold(f64::MIN, f64::max));
    let pt = |r: f64, s: f64| -> P2 { [r * u[0] + s * b[0], r * u[1] + s * b[1]] };
    let valid = |r: f64, s: f64| -> bool {
        let q = [pt(r, s), pt(r + aw, s), pt(r + aw, s + band), pt(r, s + band)];
        q.iter().all(|c| point_in_ring(*c, &plan))
            && (0..plan.len()).all(|i| quad_dist_seg(&q, plan[i], plan[(i + 1) % plan.len()]) >= setback - 1e-9)
            && obstacles.iter().all(|o| quad_dist_poly(&q, o) >= clearance - 1e-9)
    };
    let mut out = vec![];
    let mut k = 0u32;
    loop {
        let s = s0 + setback + k as f64 * pitch;
        if s + band > s1 - setback + 1e-9 { break; }
        let mut r = r0 + setback;
        while r + aw <= r1 - setback + 1e-9 {
            if !valid(r, s) { r += 0.05; continue; }
            let c = pt(r + aw / 2.0, s + band / 2.0);
            let z0 = zroof([c[0], c[1]]) + rack.ballast_clearance_m;
            let sides: &[(V3, V3, f64, f64)] = if ew { &[(u, b, r, s), (scale(u, -1.0), scale(b, -1.0), r + aw, s + band)] } else { &[(u, b, r, s)] };
            for (side, &(uu, bb, rr, ss)) in sides.iter().enumerate() {
                let o2 = pt(rr, ss);
                let o = [o2[0], o2[1], z0];
                let v = up(bb);
                let nrm = cross(uu, v);
                for j in 0..rack.modules_up {
                    let py = j as f64 * (as_ + gy);
                    let at = |dx: f64, dy: f64| add(o, add(scale(uu, dx), scale(v, dy)));
                    out.push(((2 * k + side as u32) * rack.modules_up + j, 0, [at(0.0, py), at(aw, py), at(aw, py + as_), at(0.0, py + as_)], nrm, !landscape));
                }
            }
            r += aw + gx;
        }
        k += 1;
    }
    if out.is_empty() { return Err("no rack fits on this roof with the given setbacks and keep-outs".into()); }
    Ok(out)
}
