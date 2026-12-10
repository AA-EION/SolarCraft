// SPDX-License-Identifier: GPL-3.0-or-later
//! 3D cable routes and trays (LAY-019): polylines in the scene for DC home runs,
//! DC mains, AC runs from an inverter to the grid connection point, and cable
//! trays. Lengths come from the 3D path (plus slack). A route linked to a string
//! sets that string's home-run length; the application imports the routes into
//! the cable plan (`source_route` = route id), which feeds cable losses and the
//! bill of materials.
use crate::mesh::dist;
use crate::{Scene, V3};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CableKind {
    /// String home run (both conductors follow the path): + and − from the string ends to the inverter.
    DcHomeRun,
    DcMain,
    /// Inverter AC output to the grid connection point.
    Ac,
    /// Cable tray or conduit carrying other routes; counted in metres, not as a circuit.
    Tray,
}

/// Rectilinear route generated between two points: up by `rise_m` above the higher end, across x then y, down.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct AutoRoute { pub from: V3, pub to: V3, #[serde(default)] pub rise_m: f64 }

impl AutoRoute {
    pub fn path(&self) -> Vec<V3> {
        let top = self.from[2].max(self.to[2]) + self.rise_m.max(0.0);
        let mut v = vec![self.from, [self.from[0], self.from[1], top], [self.to[0], self.from[1], top], [self.to[0], self.to[1], top], self.to];
        v.dedup_by(|a, b| dist(*a, *b) < 1e-9);
        v
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CableRoute {
    #[serde(default)]
    pub id: String,
    pub name: String,
    pub kind: CableKind,
    #[serde(default)]
    pub path: Vec<V3>,
    /// Fill `path` from this when the path is empty.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auto: Option<AutoRoute>,
    /// String route (`fld-4/s1`) a DC home run serves.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub string: Option<String>,
    /// Inverter unit (electrical design id) an AC run or DC main belongs to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unit: Option<String>,
    /// Phases of an AC run (1 or 3).
    #[serde(default = "three")]
    pub phases: u32,
    /// Extra length for terminations, risers into buildings and service loops, metres.
    #[serde(default)]
    pub slack_m: f64,
    /// Parallel identical runs this route stands for.
    #[serde(default = "one")]
    pub circuits: u32,
    /// Tray width, metres (trays only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub width_m: Option<f64>,
}

fn three() -> u32 { 3 }
fn one() -> u32 { 1 }

impl CableRoute {
    /// Length of the 3D polyline, metres.
    pub fn path_length_m(&self) -> f64 { self.path.windows(2).map(|w| dist(w[0], w[1])).sum() }
    /// Installed length of one run: path plus slack.
    pub fn length_m(&self) -> f64 { self.path_length_m() + self.slack_m }
}

impl Scene {
    pub fn cable(&self, id: &str) -> Option<&CableRoute> { self.cables.iter().find(|c| c.id == id) }

    /// Make linked string home runs agree with their 3D routes: both conductors, 2 × route length.
    pub(crate) fn sync_cable_links(&mut self) {
        let links: Vec<(String, f64)> = self.cables.iter().filter(|c| c.kind == CableKind::DcHomeRun).filter_map(|c| Some((c.string.clone()?, 2.0 * c.length_m()))).collect();
        for (sid, len) in links {
            if let Some(r) = self.fields.iter_mut().flat_map(|f| f.strings.iter_mut()).find(|r| r.id == sid) { r.home_run_m = len; }
        }
    }
}

pub(crate) fn validate(s: &Scene) -> Vec<crate::Issue> {
    let mut out = vec![];
    let mk = |sev: &str, id: &str, m: String| crate::Issue { severity: sev.into(), code: "SCENE_CABLE".into(), subject: id.into(), message: m };
    for c in &s.cables {
        if c.path.len() < 2 || c.path.iter().flatten().any(|v| !v.is_finite()) { out.push(mk("error", &c.id, format!("{}: a cable route needs at least two finite points", c.id))); continue; }
        if let Some(sid) = &c.string {
            if c.kind != CableKind::DcHomeRun { out.push(mk("warning", &c.id, format!("{}: only DC home runs link to strings", c.id))); }
            else if !s.fields.iter().flat_map(|f| &f.strings).any(|r| &r.id == sid) { out.push(mk("warning", &c.id, format!("{}: string {sid} does not exist (route strings first)", c.id))); }
        }
        if !matches!(c.phases, 1 | 3) || c.circuits == 0 || c.slack_m < 0.0 { out.push(mk("error", &c.id, format!("{}: phases must be 1 or 3, circuits at least 1, slack not negative", c.id))); }
    }
    out
}

/// Automatic routing on a roof face (LAY-019): shortest path in the face plane from `from` to the point
/// where the cable leaves the roof, around roof openings and objects standing on the face (grown by
/// `clearance_m`), then straight down the facade to the height of `to` and across to it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FaceRouting {
    /// Roof face carrying the cable (`bld-1/roof-0`).
    pub face: String,
    pub from: V3,
    /// Inverter (or combiner) location.
    pub to: V3,
    /// Distance kept from every obstacle, metres.
    #[serde(default = "default_clearance")]
    pub clearance_m: f64,
    /// Height of the cable above the roof surface, metres.
    #[serde(default = "default_lift")]
    pub lift_m: f64,
    /// Where the cable leaves the roof (a point on the outline); default: the outline point closest to `to`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit: Option<V3>,
    /// Treat placed modules of every field on the face as obstacles (cable runs beside them, not under).
    #[serde(default)]
    pub avoid_modules: bool,
}
fn default_clearance() -> f64 { 0.3 }
fn default_lift() -> f64 { 0.05 }

type Pt = [f64; 2];

fn inflate_convex(poly: &[Pt], d: f64) -> Vec<Pt> {
    let n = poly.len();
    (0..n).map(|i| {
        let (p, c, q) = (poly[(i + n - 1) % n], poly[i], poly[(i + 1) % n]);
        let nrm = |a: Pt, b: Pt| { let (dx, dy) = (b[0] - a[0], b[1] - a[1]); let l = dx.hypot(dy).max(1e-12); [dy / l, -dx / l] };
        let (n0, n1) = (nrm(p, c), nrm(c, q));
        let k = (1.0 + n0[0] * n1[0] + n0[1] * n1[1]).max(0.2);
        [c[0] + d * (n0[0] + n1[0]) / k, c[1] + d * (n0[1] + n1[1]) / k]
    }).collect()
}

/// True when the open segment a-b runs through the strict interior of the convex CCW polygon.
fn through_interior(a: Pt, b: Pt, poly: &[Pt]) -> bool {
    let (mut t0, mut t1) = (0.0f64, 1.0f64);
    let d = [b[0] - a[0], b[1] - a[1]];
    let n = poly.len();
    for i in 0..n {
        let (p, q) = (poly[i], poly[(i + 1) % n]);
        let l = (q[0] - p[0]).hypot(q[1] - p[1]).max(1e-12);
        let nrm = [(q[1] - p[1]) / l, -(q[0] - p[0]) / l]; // outward for CCW
        let f0 = nrm[0] * (a[0] - p[0]) + nrm[1] * (a[1] - p[1]) + 1e-6;
        let df = nrm[0] * d[0] + nrm[1] * d[1];
        // Interior: f0 + t df < 0.
        if df.abs() < 1e-12 { if f0 >= 0.0 { return false; } continue; }
        let t = -f0 / df;
        if df > 0.0 { t1 = t1.min(t); } else { t0 = t0.max(t); }
        if t1 - t0 <= 1e-9 { return false; }
    }
    t1 - t0 > 1e-9
}

fn point_on_boundary(p: Pt, ring: &[Pt]) -> bool {
    (0..ring.len()).any(|i| solarcraft_geometry::poly::point_segment_distance(p, ring[i], ring[(i + 1) % ring.len()]) < 1e-6)
}

fn inside_outline(a: Pt, b: Pt, outline: &[Pt]) -> bool {
    use solarcraft_geometry::poly::point_in_ring;
    let len = (b[0] - a[0]).hypot(b[1] - a[1]);
    let steps = ((len / 0.1).ceil() as usize).clamp(1, 2000);
    (0..=steps).all(|k| { let t = k as f64 / steps as f64; let p = [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t]; point_in_ring(p, outline) || point_on_boundary(p, outline) })
}

impl FaceRouting {
    /// The polyline: along the roof around obstacles, down at the exit, across to `to`.
    pub fn path(&self, scene: &Scene) -> Result<Vec<V3>, String> {
        use crate::mesh::{self, Role};
        use crate::place::{hull, keepouts, roof_face, Frame};
        use solarcraft_geometry::poly::{point_in_ring, point_segment_distance, ring_area};
        if self.from.iter().chain(&self.to).any(|v| !v.is_finite()) || !(0.0..=10.0).contains(&self.clearance_m) { return Err("from, to and clearance_m (0-10 m) must be valid".into()); }
        let roof = roof_face(scene, &self.face)?;
        if roof.role != Role::Roof { return Err(format!("{} is not a roof face", self.face)); }
        let fr = Frame::of(&roof);
        if fr.n[2] < 0.05 { return Err(format!("{} faces down or is vertical", self.face)); }
        let z = mesh::plane_z(&roof.outer).ok_or("the roof face is vertical")?;
        let to_face = |p: V3| fr.to2([p[0], p[1], z([p[0], p[1]])]);
        let mut outline: Vec<Pt> = roof.outer.iter().map(|p| fr.to2(*p)).collect();
        if ring_area(&outline) < 0.0 { outline.reverse(); }
        // Obstacles as inflated convex hulls (holes and everything standing on the face).
        let mut obstacles: Vec<Vec<Pt>> = roof.holes.iter().map(|h| h.iter().map(|p| fr.to2(*p)).collect::<Vec<_>>()).map(hull).collect();
        obstacles.extend(keepouts(scene, &roof, &fr));
        if self.avoid_modules {
            for f in scene.fields.iter().filter(|f| f.mount.face() == Some(self.face.as_str())) {
                for m in &f.modules { obstacles.push(hull(m.corners.iter().map(|c| fr.to2(*c)).collect())); }
            }
        }
        let obstacles: Vec<Vec<Pt>> = obstacles.into_iter().filter(|o| o.len() >= 3).map(|o| inflate_convex(&o, self.clearance_m)).collect();
        let start = to_face(self.from);
        if !point_in_ring(start, &outline) && !point_on_boundary(start, &outline) { return Err("the start point is not on the roof face".into()); }
        if obstacles.iter().any(|o| point_in_ring(start, o) && !point_on_boundary(start, o)) { return Err("the start point is inside an obstacle or its clearance zone; reduce clearance_m or move the start".into()); }
        let goal = match self.exit {
            Some(p) => to_face(p),
            None => {
                let t = to_face(self.to);
                let mut best = (f64::MAX, outline[0]);
                for i in 0..outline.len() {
                    let (a, b) = (outline[i], outline[(i + 1) % outline.len()]);
                    let ab = [b[0] - a[0], b[1] - a[1]];
                    let l2 = (ab[0] * ab[0] + ab[1] * ab[1]).max(1e-12);
                    let s = (((t[0] - a[0]) * ab[0] + (t[1] - a[1]) * ab[1]) / l2).clamp(0.0, 1.0);
                    let q = [a[0] + ab[0] * s, a[1] + ab[1] * s];
                    let d = point_segment_distance(t, a, b);
                    if d < best.0 { best = (d, q); }
                }
                best.1
            }
        };
        if obstacles.iter().any(|o| point_in_ring(goal, o) && !point_on_boundary(goal, o)) { return Err("the roof exit is inside an obstacle's clearance zone; pass another `exit` or a smaller clearance_m".into()); }
        // Visibility graph.
        let mut nodes: Vec<Pt> = vec![start, goal];
        for o in &obstacles { for p in o { if point_in_ring(*p, &outline) { nodes.push(*p); } } }
        for p in &outline { if !obstacles.iter().any(|o| point_in_ring(*p, o)) { /* reflex corners of non-convex roofs */ nodes.push(*p); } }
        let visible = |a: Pt, b: Pt| !obstacles.iter().any(|o| through_interior(a, b, o)) && inside_outline(a, b, &outline);
        let n = nodes.len();
        let mut dist = vec![f64::INFINITY; n];
        let mut prev = vec![usize::MAX; n];
        let mut done = vec![false; n];
        dist[0] = 0.0;
        for _ in 0..n {
            let Some(u) = (0..n).filter(|i| !done[*i] && dist[*i].is_finite()).min_by(|a, b| dist[*a].total_cmp(&dist[*b])) else { break };
            done[u] = true;
            if u == 1 { break; }
            for v in 0..n {
                if done[v] { continue; }
                let d = dist[u] + (nodes[u][0] - nodes[v][0]).hypot(nodes[u][1] - nodes[v][1]);
                if d < dist[v] && visible(nodes[u], nodes[v]) { dist[v] = d; prev[v] = u; }
            }
        }
        if !dist[1].is_finite() { return Err("no route around the obstacles; reduce clearance_m".into()); }
        let mut chain = vec![1usize];
        while *chain.last().unwrap() != 0 { chain.push(prev[*chain.last().unwrap()]); }
        chain.reverse();
        let mut path: Vec<V3> = chain.iter().map(|&i| fr.to3(nodes[i], self.lift_m)).collect();
        path[0] = self.from;
        let exit = *path.last().unwrap();
        path.push([exit[0], exit[1], self.to[2].min(exit[2])]);
        path.push(self.to);
        path.dedup_by(|a, b| dist3(*a, *b) < 1e-6);
        // Remove collinear interior points.
        let mut out: Vec<V3> = vec![];
        for p in path {
            while out.len() >= 2 {
                let (a, b) = (out[out.len() - 2], out[out.len() - 1]);
                let (u, v) = (crate::mesh::sub(b, a), crate::mesh::sub(p, b));
                let c = crate::mesh::cross(u, v);
                let (lu, lv) = (crate::mesh::dot(u, u).sqrt(), crate::mesh::dot(v, v).sqrt());
                if crate::mesh::dot(c, c).sqrt() < 1e-9 * (lu * lv).max(1e-12) && crate::mesh::dot(u, v) > 0.0 { out.pop(); } else { break; }
            }
            out.push(p);
        }
        Ok(out)
    }
}

fn dist3(a: V3, b: V3) -> f64 { dist(a, b) }
