// SPDX-License-Identifier: GPL-3.0-or-later
//! Plan-image tracing (LAY-004): a scanned or screenshot plan, calibrated by two reference points and a known
//! distance (or by two points with known scene or latitude/longitude positions, or by a surveyed rectangle
//! through the Photo Plan rectification), and footprints traced on it in pixels become building objects.
//!
//! Image coordinates are pixels, x right, y down; the image's top is north unless `north_deg` says that the
//! top points elsewhere (bearing of the image's up direction, clockwise from scene north).
use crate::{geo, Edit, Georef, Kind, Roof, Source, P2};
use serde::{Deserialize, Serialize};
use solarcraft_geometry::photo::{Calibration, Control};
use std::collections::BTreeMap;

/// Where a calibration reference point lies in the scene.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum At {
    Scene { x: f64, y: f64 },
    LatLon { latitude: f64, longitude: f64 },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RefPoint { pub image: P2, pub at: At }

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum PlanCalibration {
    /// Two image points `a` and `b` that are `distance_m` apart: uniform scale. Point `a` lands on `origin`.
    Scale { a: P2, b: P2, distance_m: f64, #[serde(default)] origin: P2, #[serde(default)] north_deg: f64 },
    /// Two image points with known scene (x, y metres) or latitude/longitude positions: scale, rotation and
    /// position. `distance_m`, when given, is checked against the two positions.
    Georef { a: RefPoint, b: RefPoint, #[serde(default)] distance_m: Option<f64> },
    /// A surveyed rectangle seen in perspective (Photo Plan rectification): `control.corners` are normalised
    /// image points (eave-left, eave-right, upper-right, upper-left); the rectangle's lower-left corner lands on `origin`.
    Rectify { control: Control, #[serde(default)] origin: P2, #[serde(default)] north_deg: f64 },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TracedFootprint {
    #[serde(default)]
    pub name: Option<String>,
    /// Corner pixels in order.
    pub points: Vec<P2>,
    #[serde(default = "eave")]
    pub eave_height_m: f64,
    #[serde(default)]
    pub base_z: f64,
    #[serde(default = "flat")]
    pub roof: Roof,
}
fn eave() -> f64 { 3.0 }
fn flat() -> Roof { Roof::Flat }

/// Image pixel to scene metres.
pub struct Transform { f: Box<dyn Fn(P2) -> Option<P2>>, pub description: String, pub metres_per_pixel: Option<f64> }

fn rotate_cw(v: P2, deg: f64) -> P2 { geo::scene_to_true(v, deg) }

impl PlanCalibration {
    pub fn transform(&self, georef: &Georef, image_size: P2) -> Result<Transform, String> {
        if !(image_size[0] > 0.0 && image_size[1] > 0.0) { return Err("image_size must be positive".into()); }
        match self {
            PlanCalibration::Scale { a, b, distance_m, origin, north_deg } => {
                let px = (b[0] - a[0]).hypot(b[1] - a[1]);
                if px.is_nan() || px <= 1.0 || !(*distance_m > 0.0 && distance_m.is_finite()) { return Err("the two reference points must be more than a pixel apart and distance_m positive".into()); }
                let (s, a, origin, north) = (distance_m / px, *a, *origin, *north_deg);
                Ok(Transform { f: Box::new(move |p| { let v = rotate_cw([(p[0] - a[0]) * s, -(p[1] - a[1]) * s], north); Some([origin[0] + v[0], origin[1] + v[1]]) }),
                    description: format!("scale {s:.5} m per pixel from {distance_m} m over {px:.1} px"), metres_per_pixel: Some(s) })
            }
            PlanCalibration::Georef { a, b, distance_m } => {
                let resolve = |at: &At| match at { At::Scene { x, y } => [*x, *y], At::LatLon { latitude, longitude } => geo::to_local(georef.latitude, georef.longitude, georef.true_north_deg, *latitude, *longitude) };
                let (pa, pb) = (resolve(&a.at), resolve(&b.at));
                let (ia, ib) = ([a.image[0], -a.image[1]], [b.image[0], -b.image[1]]);
                let (iv, sv) = ([ib[0] - ia[0], ib[1] - ia[1]], [pb[0] - pa[0], pb[1] - pa[1]]);
                let (il, sl) = (iv[0].hypot(iv[1]), sv[0].hypot(sv[1]));
                if il.is_nan() || il <= 1.0 || sl.is_nan() || sl <= 0.01 { return Err("the two reference points must differ in the image (more than a pixel) and in the scene".into()); }
                if let Some(d) = distance_m { if (d - sl).abs() > 0.02 * d.max(1.0) { return Err(format!("distance_m {d} disagrees with the {sl:.2} m between the two reference positions")); } }
                // Complex similarity z' = pa + (z - ia) * k with k = sv / iv.
                let k = [(sv[0] * iv[0] + sv[1] * iv[1]) / (il * il), (sv[1] * iv[0] - sv[0] * iv[1]) / (il * il)];
                let s = sl / il;
                Ok(Transform { f: Box::new(move |p| { let z = [p[0] - ia[0], -p[1] - ia[1]]; Some([pa[0] + z[0] * k[0] - z[1] * k[1], pa[1] + z[0] * k[1] + z[1] * k[0]]) }),
                    description: format!("georeferenced by two points: {s:.5} m per pixel, rotation {:.2} deg", k[1].atan2(k[0]).to_degrees()), metres_per_pixel: Some(s) })
            }
            PlanCalibration::Rectify { control, origin, north_deg } => {
                let cal = Calibration::new(control).map_err(str::to_string)?;
                let (origin, north, size) = (*origin, *north_deg, image_size);
                Ok(Transform { f: Box::new(move |p| { let q = cal.plane_at([p[0] / size[0], p[1] / size[1]])?; let v = rotate_cw(q, north); Some([origin[0] + v[0], origin[1] + v[1]]) }),
                    description: format!("rectified {:.2} x {:.2} m rectangle (perspective corrected)", control.width_m, control.depth_m), metres_per_pixel: None })
            }
        }
    }
}

impl std::fmt::Debug for Transform { fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { write!(f, "Transform({})", self.description) } }

impl Transform { pub fn apply(&self, p: P2) -> Option<P2> { (self.f)(p) } }

/// Build `AddObject` edits for traced footprints. Returns the edits and the footprints in metres (for reporting).
pub fn footprint_edits(georef: &Georef, calibration: &PlanCalibration, image_size: P2, image_name: &str, traces: &[TracedFootprint]) -> Result<(Vec<Edit>, Vec<Vec<P2>>, String), String> {
    if traces.is_empty() { return Err("trace at least one footprint".into()); }
    let t = calibration.transform(georef, image_size)?;
    let mut edits = vec![];
    let mut rings = vec![];
    for (k, tr) in traces.iter().enumerate() {
        let label = tr.name.clone().unwrap_or_else(|| format!("Traced building {}", k + 1));
        if tr.points.len() < 3 { return Err(format!("{label}: a footprint needs at least 3 corners")); }
        if tr.points.iter().flatten().any(|v| !v.is_finite()) { return Err(format!("{label}: coordinates must be finite")); }
        if tr.points.iter().any(|p| p[0] < -0.5 || p[1] < -0.5 || p[0] > image_size[0] + 0.5 || p[1] > image_size[1] + 0.5) { return Err(format!("{label}: a corner lies outside the {} x {} px image", image_size[0], image_size[1])); }
        let mut ring: Vec<P2> = tr.points.iter().map(|p| t.apply(*p).ok_or_else(|| format!("{label}: a corner cannot be rectified (beyond the horizon of the calibration)"))).collect::<Result<_, _>>()?;
        ring.dedup_by(|a, b| (a[0] - b[0]).hypot(a[1] - b[1]) < 0.02);
        if ring.len() >= 2 && (ring[0][0] - ring[ring.len() - 1][0]).hypot(ring[0][1] - ring[ring.len() - 1][1]) < 0.02 { ring.pop(); }
        if ring.len() < 3 || solarcraft_geometry::poly::ring_area(&ring).abs() < 0.5 { return Err(format!("{label}: the footprint covers under 0.5 m2 after scaling; check the calibration distance")); }
        if !crate::simple_polygon(&ring) { return Err(format!("{label}: the traced outline crosses itself")); }
        if !(tr.eave_height_m > 0.0 && tr.eave_height_m.is_finite()) { return Err(format!("{label}: eave height must be positive")); }
        if matches!(tr.roof, Roof::Gable { .. } | Roof::Hip { .. } | Roof::HipWithSetback { .. }) && !crate::is_rectangle(&ring) {
            return Err(format!("{label}: gable and hip roofs need a rectangular footprint; trace a rectangle or use a flat or shed roof"));
        }
        let mut properties = BTreeMap::new();
        properties.insert("trace:image".to_string(), image_name.to_string());
        properties.insert("trace:calibration".to_string(), t.description.clone());
        edits.push(Edit::AddObject {
            id: None, name: label, layer: Some("traced".into()),
            kind: Kind::Building { footprint: ring.clone(), base_z: tr.base_z, eave_height: tr.eave_height_m, roof: tr.roof, openings: vec![] },
            properties,
            source: Some(Source { format: "plan_trace".into(), file: image_name.into(), external_id: format!("trace-{}", k + 1), local_geometry: false }),
        });
        rings.push(ring);
    }
    Ok((edits, rings, t.description))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(x0: f64, y0: f64, x1: f64, y1: f64) -> Vec<P2> { vec![[x0, y0], [x1, y0], [x1, y1], [x0, y1]] }
    fn tr(points: Vec<P2>) -> TracedFootprint { TracedFootprint { name: None, points, eave_height_m: 6.0, base_z: 0.0, roof: Roof::Flat } }
    fn area(r: &[P2]) -> f64 { solarcraft_geometry::poly::ring_area(r).abs() }

    #[test]
    fn two_point_scale_gives_metres_and_north_up() {
        // A 20 m dimension line spans 200 px: 0.1 m per pixel. A 300 x 200 px box is 30 x 20 m; image-up is north.
        let cal = PlanCalibration::Scale { a: [100.0, 500.0], b: [300.0, 500.0], distance_m: 20.0, origin: [0.0, 0.0], north_deg: 0.0 };
        let (edits, rings, note) = footprint_edits(&Georef::default(), &cal, [800.0, 600.0], "plan.png", &[tr(rect(100.0, 300.0, 400.0, 500.0))]).unwrap();
        assert!(note.contains("0.10000"));
        assert!((area(&rings[0]) - 600.0).abs() < 1e-9);
        assert_eq!(rings[0][0], [0.0, 20.0]);
        assert!((rings[0][2][0] - 30.0).abs() < 1e-9 && rings[0][2][1].abs() < 1e-9, "north is up the image: {:?}", rings[0]);
        let Edit::AddObject { kind: Kind::Building { footprint, eave_height, .. }, source, layer, .. } = &edits[0] else { panic!() };
        assert_eq!((footprint.len(), *eave_height, layer.as_deref()), (4, 6.0, Some("traced")));
        assert_eq!(source.as_ref().unwrap().format, "plan_trace");
        // The image's top pointing east (north_deg 90) turns the box: image-up becomes scene +x.
        let cal = PlanCalibration::Scale { a: [100.0, 500.0], b: [300.0, 500.0], distance_m: 20.0, origin: [5.0, 5.0], north_deg: 90.0 };
        let (_, rings, _) = footprint_edits(&Georef::default(), &cal, [800.0, 600.0], "p", &[tr(rect(100.0, 300.0, 400.0, 500.0))]).unwrap();
        assert!((rings[0][0][0] - 25.0).abs() < 1e-9 && (rings[0][0][1] - 5.0).abs() < 1e-9, "{:?}", rings[0]);
    }

    #[test]
    fn georeferenced_points_set_scale_rotation_and_position() {
        let g = Georef { latitude: 47.0, longitude: 8.0, elevation: 0.0, true_north_deg: 0.0 };
        // Image x axis runs along scene +y (north): reference a at scene (10, 10), b 50 m further north, 500 px away.
        let cal = PlanCalibration::Georef { a: RefPoint { image: [0.0, 0.0], at: At::Scene { x: 10.0, y: 10.0 } }, b: RefPoint { image: [500.0, 0.0], at: At::Scene { x: 10.0, y: 60.0 } }, distance_m: Some(50.0) };
        let t = cal.transform(&g, [800.0, 600.0]).unwrap();
        let p = t.apply([250.0, 0.0]).unwrap();
        assert!((p[0] - 10.0).abs() < 1e-9 && (p[1] - 35.0).abs() < 1e-9, "{p:?}");
        // Image-down (+y px) is then scene +x (clockwise 90 degrees from north-up).
        let q = t.apply([0.0, 100.0]).unwrap();
        assert!((q[0] - 20.0).abs() < 1e-9 && (q[1] - 10.0).abs() < 1e-9, "{q:?}");
        // Latitude/longitude positions go through the tangent plane at the site.
        let cal = PlanCalibration::Georef { a: RefPoint { image: [0.0, 600.0], at: At::LatLon { latitude: 47.0, longitude: 8.0 } }, b: RefPoint { image: [800.0, 600.0], at: At::LatLon { latitude: 47.0, longitude: 8.001 } }, distance_m: None };
        let t = cal.transform(&g, [800.0, 600.0]).unwrap();
        let p = t.apply([800.0, 0.0]).unwrap();
        assert!((p[0] - 75.9).abs() < 0.3 && (p[1] - 600.0 * 75.9 / 800.0).abs() < 0.3, "{p:?}");
        let bad = PlanCalibration::Georef { a: RefPoint { image: [0.0, 0.0], at: At::Scene { x: 0.0, y: 0.0 } }, b: RefPoint { image: [100.0, 0.0], at: At::Scene { x: 30.0, y: 0.0 } }, distance_m: Some(50.0) };
        assert!(bad.transform(&g, [800.0, 600.0]).unwrap_err().contains("disagrees"));
    }

    #[test]
    fn rectified_perspective_plan_matches_the_surveyed_rectangle() {
        // A 10 x 5 m rectangle photographed in perspective (corners normalised); trace a point at its middle and a corner.
        let known = [[0.65, 0.16, 0.12], [-0.08, -0.61, 0.92], [0.24, 0.31, 1.0]];
        let img = |p: P2| { let w = known[2][0] * p[0] + known[2][1] * p[1] + known[2][2]; [(known[0][0] * p[0] + known[0][1] * p[1] + known[0][2]) / w, (known[1][0] * p[0] + known[1][1] * p[1] + known[1][2]) / w] };
        let plane = [[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]];
        let control = Control { corners: plane.map(img), width_m: 10.0, depth_m: 5.0 };
        let cal = PlanCalibration::Rectify { control, origin: [2.0, 3.0], north_deg: 0.0 };
        let size = [1000.0, 800.0];
        let px = |p: P2| { let n = img(p); [n[0] * size[0], n[1] * size[1]] };
        // A 4 x 2 m building inside the rectangle starting 1 m from its lower-left corner.
        let b = vec![px([0.1, 0.2]), px([0.5, 0.2]), px([0.5, 0.6]), px([0.1, 0.6])];
        let (_, rings, _) = footprint_edits(&Georef::default(), &cal, size, "photo.jpg", &[tr(b)]).unwrap();
        assert!((area(&rings[0]) - 4.0 * 2.0).abs() < 1e-6, "{}", area(&rings[0]));
        assert!((rings[0][0][0] - 3.0).abs() < 1e-6 && (rings[0][0][1] - 4.0).abs() < 1e-6, "{:?}", rings[0][0]);
    }

    #[test]
    fn bad_traces_are_refused_with_the_footprint_named() {
        let cal = PlanCalibration::Scale { a: [0.0, 0.0], b: [100.0, 0.0], distance_m: 10.0, origin: [0.0, 0.0], north_deg: 0.0 };
        let g = Georef::default();
        let size = [400.0, 300.0];
        let one = |points: Vec<P2>| footprint_edits(&g, &cal, size, "p", &[TracedFootprint { name: Some("Shed".into()), ..tr(points) }]).unwrap_err();
        assert!(one(vec![[0.0, 0.0], [10.0, 10.0]]).contains("Shed") && one(vec![[0.0, 0.0], [10.0, 10.0]]).contains("3 corners"));
        assert!(one(rect(0.0, 0.0, 3.0, 3.0)).contains("under 0.5"));
        assert!(one(vec![[10.0, 60.0], [210.0, 60.0], [210.0, 160.0], [60.0, 160.0], [60.0, 10.0]]).contains("crosses itself"));
        assert!(one(rect(10.0, 10.0, 500.0, 100.0)).contains("outside"));
        assert!(footprint_edits(&g, &cal, size, "p", &[]).is_err());
        let gable = TracedFootprint { roof: Roof::Gable { pitch_deg: 30.0 }, ..tr(vec![[0.0, 0.0], [100.0, 0.0], [120.0, 80.0], [0.0, 90.0]]) };
        assert!(footprint_edits(&g, &cal, size, "p", &[gable]).unwrap_err().contains("rectangular"));
        assert!(PlanCalibration::Scale { a: [5.0, 5.0], b: [5.0, 5.0], distance_m: 10.0, origin: [0.0; 2], north_deg: 0.0 }.transform(&g, size).is_err());
        // Traced buildings validate and take modules like any other.
        let (edits, _, _) = footprint_edits(&g, &cal, size, "p", &[tr(rect(0.0, 0.0, 200.0, 120.0))]).unwrap();
        let s = crate::apply(&crate::Scene::new(g), &edits).unwrap().0;
        assert!(crate::validate(&s).iter().all(|i| i.severity != "error"));
    }
}
