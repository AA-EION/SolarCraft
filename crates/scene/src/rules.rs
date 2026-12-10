// SPDX-License-Identifier: GPL-3.0-or-later
//! Fire paths and keep-out rules (LAY-012): per-edge setbacks by roof-edge kind
//! (eave, ridge, hip, valley, free edge), access pathways every N metres or N
//! modules, and obstacle clearance. A [`RuleSet`] on a field's layout is applied
//! while modules are placed; [`check`] reports violations per field for
//! placements that were edited by hand or imported.
//!
//! The two presets are GENERIC examples built from concepts common to public
//! model fire codes for rooftop PV (clear pathways from eave to ridge, ridge
//! and hip setbacks, perimeter setbacks and sub-array pathways on large roofs).
//! They are not any jurisdiction's law: confirm the locally adopted code and the
//! authority having jurisdiction before relying on them.
use crate::mesh::{self, Face, Role};
use crate::place::{Frame, ModuleField};
use crate::{Scene, P2, V3};
use serde::{Deserialize, Serialize};
use solarcraft_geometry::layout::{LayoutParams, RoofFace};
use solarcraft_geometry::poly::{point_in_ring, segment_segment_distance, Rect};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PathDir {
    /// A corridor running up the slope (spaced along the eave direction).
    UpSlope,
    /// A corridor running across the slope (spaced up the slope).
    AcrossSlope,
}

/// Clear pathway of `width_m` after every `every_m` metres, or every `every_modules` modules.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PathRule {
    pub direction: PathDir,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub every_m: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub every_modules: Option<u32>,
    pub width_m: f64,
}

/// A configurable rule set. Unset values fall back to the `preset` (when given), then to the layout's plain setback.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct RuleSet {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preset: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub eave_m: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ridge_m: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hip_m: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub valley_m: Option<f64>,
    /// Rakes, free edges and the perimeter of flat roofs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub edge_m: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub obstacle_m: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub paths: Option<Vec<PathRule>>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Resolved {
    pub name: String,
    pub note: String,
    pub eave_m: Option<f64>,
    pub ridge_m: Option<f64>,
    pub hip_m: Option<f64>,
    pub valley_m: Option<f64>,
    pub edge_m: Option<f64>,
    pub obstacle_m: Option<f64>,
    pub paths: Vec<PathRule>,
}

pub const PRESETS: &[(&str, &str)] = &[
    ("generic_ifc_residential", "Generic residential rule in the style of model fire codes (IFC-type): 0.91 m (3 ft) clear pathway along hips and the eave-to-ridge access side, 0.46 m (18 in) ridge setback, 0.46 m valleys, 0.91 m free edges. Illustrative, not a legal statement; check the locally adopted code."),
    ("generic_large_roof_access", "Generic large flat-roof rule: 1.5 m perimeter setback, 1.2 m (4 ft) pathways between sub-arrays at most 45 m apart in both directions, 0.9 m around obstacles. Illustrative, not a legal statement; check the locally adopted code."),
];

fn preset(name: &str) -> Option<RuleSet> {
    let up = |every: f64, width: f64| PathRule { direction: PathDir::UpSlope, every_m: Some(every), every_modules: None, width_m: width };
    Some(match name {
        "generic_ifc_residential" => RuleSet { preset: None, eave_m: Some(0.0), ridge_m: Some(0.46), hip_m: Some(0.91), valley_m: Some(0.46), edge_m: Some(0.91), obstacle_m: Some(0.3), paths: Some(vec![]) },
        "generic_large_roof_access" => RuleSet { preset: None, eave_m: Some(1.5), ridge_m: Some(1.5), hip_m: Some(1.5), valley_m: Some(1.5), edge_m: Some(1.5), obstacle_m: Some(0.9),
            paths: Some(vec![up(45.0, 1.2), PathRule { direction: PathDir::AcrossSlope, every_m: Some(45.0), every_modules: None, width_m: 1.2 }]) },
        _ => return None,
    })
}

impl RuleSet {
    pub fn preset(name: &str) -> Option<RuleSet> { preset(name).map(|mut r| { r.preset = Some(name.into()); r }) }

    pub fn resolve(&self) -> Result<Resolved, String> {
        let base = match &self.preset { Some(n) => preset(n).ok_or_else(|| format!("unknown rule preset '{n}'"))?, None => RuleSet::default() };
        let pick = |a: Option<f64>, b: Option<f64>| a.or(b);
        let r = Resolved {
            name: self.preset.clone().unwrap_or_else(|| "custom".into()),
            note: self.preset.as_deref().and_then(|n| PRESETS.iter().find(|p| p.0 == n)).map_or("User-defined rule set.".into(), |p| p.1.into()),
            eave_m: pick(self.eave_m, base.eave_m), ridge_m: pick(self.ridge_m, base.ridge_m), hip_m: pick(self.hip_m, base.hip_m),
            valley_m: pick(self.valley_m, base.valley_m), edge_m: pick(self.edge_m, base.edge_m), obstacle_m: pick(self.obstacle_m, base.obstacle_m),
            paths: self.paths.clone().or(base.paths).unwrap_or_default(),
        };
        let ok = |v: Option<f64>| v.is_none_or(|x| (0.0..=50.0).contains(&x));
        if ![r.eave_m, r.ridge_m, r.hip_m, r.valley_m, r.edge_m, r.obstacle_m].into_iter().all(ok) { return Err("rule distances must be between 0 and 50 m".into()); }
        for p in &r.paths {
            if !(0.05..=20.0).contains(&p.width_m) || p.every_m.is_some() == p.every_modules.is_some()
                || p.every_m.is_some_and(|m| m < 1.0) || p.every_modules.is_some_and(|n| n == 0) {
                return Err("a pathway rule needs a width (0.05–20 m) and exactly one of every_m (≥ 1) or every_modules (≥ 1)".into());
            }
        }
        Ok(r)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum EdgeKind { Eave, Ridge, Hip, Valley, Edge }

impl EdgeKind {
    fn rule(self, r: &Resolved) -> Option<f64> {
        match self { EdgeKind::Eave => r.eave_m, EdgeKind::Ridge => r.ridge_m, EdgeKind::Hip => r.hip_m, EdgeKind::Valley => r.valley_m, EdgeKind::Edge => r.edge_m }
    }
    pub fn name(self) -> &'static str {
        match self { EdgeKind::Eave => "eave_setback", EdgeKind::Ridge => "ridge_setback", EdgeKind::Hip => "hip_clearance", EdgeKind::Valley => "valley_clearance", EdgeKind::Edge => "edge_setback" }
    }
}

/// Kind of every edge of the roof face's outer ring, from the neighbouring roof faces of the same object.
pub fn classify_edges(scene: &Scene, roof: &Face) -> Vec<EdgeKind> {
    let n = mesh::normal(&roof.outer);
    let others: Vec<Face> = scene.object(&roof.object).map(|o| mesh::faces(o).into_iter().filter(|f| f.role == Role::Roof && f.id != roof.id).collect()).unwrap_or_default();
    let flat = n[2] > 0.9999;
    let near = |a: V3, b: V3| mesh::dist(a, b) < 1e-6;
    let k = roof.outer.len();
    let c = mesh::scale(roof.outer.iter().fold([0.0; 3], |a, p| mesh::add(a, *p)), 1.0 / k as f64);
    (0..k).map(|i| {
        let (p, q) = (roof.outer[i], roof.outer[(i + 1) % k]);
        let horizontal = (p[2] - q[2]).abs() < 1e-6;
        let neighbour = others.iter().find(|f| { let m = f.outer.len(); (0..m).any(|j| { let (a, b) = (f.outer[j], f.outer[(j + 1) % m]); (near(a, p) && near(b, q)) || (near(a, q) && near(b, p)) }) });
        match neighbour {
            Some(f) => {
                let m = f.outer.len();
                let fc = mesh::scale(f.outer.iter().fold([0.0; 3], |a, p| mesh::add(a, *p)), 1.0 / m as f64);
                if mesh::dot(mesh::sub(fc, p), n) < -1e-6 { if horizontal { EdgeKind::Ridge } else { EdgeKind::Hip } } else { EdgeKind::Valley }
            }
            None if flat => EdgeKind::Edge,
            None if horizontal => if c[2] > p[2] + 1e-6 { EdgeKind::Eave } else { EdgeKind::Ridge },
            None => EdgeKind::Edge,
        }
    }).collect()
}

fn rect_segment_distance(r: &Rect, a: P2, b: P2) -> f64 {
    if r.contains(a) || r.contains(b) { return 0.0; }
    let c = r.corners();
    (0..4).map(|k| segment_segment_distance(c[k], c[(k + 1) % 4], a, b)).fold(f64::INFINITY, f64::min)
}

/// Pathway strips for a face outline: (direction, start, width) spans in face coordinates.
fn strips(outline: &[P2], paths: &[PathRule], module: (f64, f64), gaps: (f64, f64)) -> Vec<(PathDir, f64, f64)> {
    let (mut x0, mut y0, mut x1, mut y1) = (f64::MAX, f64::MAX, f64::MIN, f64::MIN);
    for v in outline { x0 = x0.min(v[0]); y0 = y0.min(v[1]); x1 = x1.max(v[0]); y1 = y1.max(v[1]); }
    let mut out = vec![];
    for p in paths {
        let (lo, hi, dim, gap) = match p.direction { PathDir::UpSlope => (x0, x1, module.0, gaps.0), PathDir::AcrossSlope => (y0, y1, module.1, gaps.1) };
        let block = p.every_m.unwrap_or_else(|| p.every_modules.unwrap_or(1) as f64 * (dim + gap) - gap);
        let mut s = lo + block;
        while s < hi { out.push((p.direction, s, p.width_m)); s += block + p.width_m; }
    }
    out
}

/// Acceptance test for a module rectangle (face coordinates) under the rule set.
pub struct Fits<'a> { face: &'a RoofFace, edges: Vec<(P2, P2, f64)>, clearance: f64, strips: Vec<(PathDir, f64, f64)> }

impl Fits<'_> {
    pub fn ok(&self, r: &Rect) -> bool {
        if !r.corners().iter().all(|&c| point_in_ring(c, &self.face.outline)) { return false; }
        if self.edges.iter().any(|&(a, b, s)| rect_segment_distance(r, a, b) < s - 1e-9) { return false; }
        for ob in &self.face.obstacles {
            if r.corners().iter().any(|&c| point_in_ring(c, ob)) || ob.iter().any(|&v| r.contains(v)) { return false; }
            if r.distance_to_ring_boundary(ob) < self.clearance - 1e-9 { return false; }
        }
        !self.strips.iter().any(|&(d, s, w)| match d { PathDir::UpSlope => r.x0 < s + w - 1e-9 && r.x1 > s + 1e-9, PathDir::AcrossSlope => r.y0 < s + w - 1e-9 && r.y1 > s + 1e-9 })
    }
}

pub fn fits<'a>(scene: &Scene, roof: &Face, fr: &Frame, face: &'a RoofFace, lp: &LayoutParams, rules: &Resolved) -> Fits<'a> {
    let kinds = classify_edges(scene, roof);
    let pts: Vec<P2> = roof.outer.iter().map(|p| fr.to2(*p)).collect();
    let edges = (0..pts.len()).map(|i| (pts[i], pts[(i + 1) % pts.len()], kinds[i].rule(rules).unwrap_or(lp.setback))).collect();
    let (m0, m1) = if lp.orientation == solarcraft_geometry::layout::Orientation::Landscape { (lp.module_length, lp.module_width) } else { (lp.module_width, lp.module_length) };
    Fits { face, edges, clearance: rules.obstacle_m.unwrap_or(lp.obstacle_clearance), strips: strips(&face.outline, &rules.paths, (m0, m1), (lp.gap_x, lp.gap_y)) }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Violation { pub module: String, pub rule: String, pub required_m: f64, pub actual_m: f64 }

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Compliance {
    pub field: String,
    pub rule_set: String,
    pub note: String,
    pub compliant: bool,
    pub modules_checked: usize,
    pub violations: Vec<Violation>,
}

/// Check a field's placed modules against its rule set. `None` for fields without rules or off a roof face.
pub fn check(scene: &Scene, field: &ModuleField) -> Option<Result<Compliance, String>> {
    let rules = field.layout.rules.as_ref()?;
    let resolved = match rules.resolve() { Ok(r) => r, Err(e) => return Some(Err(e)) };
    let face_id = field.mount.face()?;
    let roof = scene.object(face_id.split('/').next()?).and_then(|o| mesh::faces(o).into_iter().find(|f| f.id == face_id))?;
    let fr = Frame::of(&roof);
    let kinds = classify_edges(scene, &roof);
    let outline: Vec<P2> = roof.outer.iter().map(|p| fr.to2(*p)).collect();
    let lp_base = field.layout.setback;
    let obstacles: Vec<Vec<P2>> = roof.holes.iter().map(|h| h.iter().map(|p| fr.to2(*p)).collect()).collect();
    let (l, w) = (field.module.length, field.module.width);
    let mut violations = vec![];
    let rects: Vec<(String, Rect)> = field.modules.iter().map(|m| {
        let p: Vec<P2> = m.corners.iter().map(|c| fr.to2(*c)).collect();
        let (x0, x1) = (p.iter().map(|q| q[0]).fold(f64::MAX, f64::min), p.iter().map(|q| q[0]).fold(f64::MIN, f64::max));
        let (y0, y1) = (p.iter().map(|q| q[1]).fold(f64::MAX, f64::min), p.iter().map(|q| q[1]).fold(f64::MIN, f64::max));
        (m.id.clone(), Rect { x0, y0, x1, y1 })
    }).collect();
    let portrait = field.modules.first().is_none_or(|m| m.portrait);
    let dims = if portrait { (w, l) } else { (l, w) };
    let sp = strips(&outline, &resolved.paths, dims, (field.layout.gap_x, field.layout.gap_y));
    for (id, r) in &rects {
        for i in 0..outline.len() {
            let req = kinds[i].rule(&resolved).unwrap_or(lp_base);
            let d = rect_segment_distance(r, outline[i], outline[(i + 1) % outline.len()]);
            if d < req - 1e-6 { violations.push(Violation { module: id.clone(), rule: kinds[i].name().into(), required_m: req, actual_m: d }); }
        }
        if let Some(req) = resolved.obstacle_m {
            for ob in &obstacles {
                let d = r.distance_to_ring_boundary(ob);
                if d < req - 1e-6 { violations.push(Violation { module: id.clone(), rule: "obstacle_clearance".into(), required_m: req, actual_m: d }); }
            }
        }
        for &(dir, s, width) in &sp {
            let (lo, hi) = match dir { PathDir::UpSlope => (r.x0, r.x1), PathDir::AcrossSlope => (r.y0, r.y1) };
            if lo < s + width - 1e-6 && hi > s + 1e-6 {
                let actual = if lo >= s { (lo - s).max(0.0) } else { (s - hi).max(0.0) };
                violations.push(Violation { module: id.clone(), rule: format!("{}_pathway", match dir { PathDir::UpSlope => "up_slope", PathDir::AcrossSlope => "across_slope" }), required_m: width, actual_m: actual });
            }
        }
    }
    Some(Ok(Compliance { field: field.id.clone(), rule_set: resolved.name, note: resolved.note, compliant: violations.is_empty(), modules_checked: rects.len(), violations }))
}
