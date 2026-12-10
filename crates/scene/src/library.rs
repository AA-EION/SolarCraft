// SPDX-License-Identifier: GPL-3.0-or-later
//! Built-in object library (LAY-007): parametric obstacles and vegetation that
//! are inserted by name (`Edit::AddFromLibrary`) and become ordinary scene
//! objects (blocks, cylinders, trees, dormers, small buildings or meshes), so
//! they shade, export and validate like anything drawn by hand.
//!
//! Tree species carry monthly crown transparency (leaf-on / leaf-off) in the
//! object property `transparency_by_month`; [`Scene::at_month`] returns the
//! scene as it stands in a given month. The object's `transparency` is the
//! annual mean, which the annual simulation uses.
use crate::mesh::{self, add, cross, norm, scale};
use crate::{Kind, MeshFace, Object, Roof, Scene, P2, V3};
use serde::Serialize;
use std::collections::BTreeMap;

#[derive(Debug, Clone, Serialize)]
pub struct Param { pub name: &'static str, pub default: f64, pub min: f64, pub max: f64, pub unit: &'static str, pub description: &'static str }

#[derive(Debug, Clone, Serialize)]
pub struct Item {
    pub name: String,
    pub category: &'static str,
    pub description: String,
    pub params: Vec<Param>,
    /// Monthly crown transparency (trees).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub transparency_by_month: Option<[f64; 12]>,
    /// Needs `on_face` (a roof face to sit on).
    pub needs_face: bool,
}

const fn p(name: &'static str, default: f64, min: f64, max: f64, unit: &'static str, description: &'static str) -> Param { Param { name, default, min, max, unit, description } }

/// (species, description, trunk height, trunk radius, crown radius, crown height, monthly transparency)
const TREES: [(&str, &str, f64, f64, f64, f64, [f64; 12]); 6] = [
    ("oak", "Deciduous broadleaf, wide crown", 3.0, 0.25, 5.0, 8.0, [0.85, 0.85, 0.75, 0.55, 0.3, 0.2, 0.2, 0.2, 0.3, 0.5, 0.75, 0.85]),
    ("maple", "Deciduous broadleaf, dense summer crown", 2.5, 0.2, 4.0, 7.0, [0.85, 0.85, 0.75, 0.5, 0.25, 0.15, 0.15, 0.15, 0.25, 0.5, 0.75, 0.85]),
    ("birch", "Deciduous, light crown", 2.5, 0.12, 2.5, 8.0, [0.85, 0.85, 0.8, 0.6, 0.4, 0.3, 0.3, 0.3, 0.4, 0.6, 0.8, 0.85]),
    ("poplar", "Deciduous, tall narrow crown", 3.0, 0.2, 2.2, 14.0, [0.85, 0.85, 0.8, 0.6, 0.35, 0.25, 0.25, 0.25, 0.35, 0.55, 0.8, 0.85]),
    ("pine", "Evergreen conifer, open crown", 4.0, 0.2, 3.0, 9.0, [0.25; 12]),
    ("spruce", "Evergreen conifer, dense cone", 1.0, 0.2, 2.5, 12.0, [0.1; 12]),
];

pub fn catalog() -> Vec<Item> {
    let it = |name: &str, category: &'static str, description: &str, params: Vec<Param>, needs_face: bool| Item { name: name.into(), category, description: description.into(), params, transparency_by_month: None, needs_face };
    let mut v = vec![
        it("chimney", "roof", "Masonry chimney stack", vec![p("length", 0.8, 0.2, 5.0, "m", "along the rotation axis"), p("width", 0.8, 0.2, 5.0, "m", "across"), p("height", 1.2, 0.1, 15.0, "m", "above the base")], false),
        it("dormer_vent", "roof", "Roof vent pipe", vec![p("radius", 0.06, 0.01, 1.0, "m", "pipe radius"), p("height", 0.4, 0.05, 5.0, "m", "above the base")], false),
        it("satellite_dish", "roof", "Dish on a mast (tilted disc)", vec![p("diameter", 0.8, 0.3, 4.0, "m", "dish diameter"), p("mast_height", 0.7, 0.1, 5.0, "m", "mast height"), p("elevation_deg", 35.0, 0.0, 85.0, "°", "dish elevation above the horizon")], false),
        it("antenna", "roof", "Thin antenna mast", vec![p("height", 4.0, 0.5, 20.0, "m", "mast height"), p("radius", 0.025, 0.005, 0.3, "m", "mast radius")], false),
        it("pole", "site", "Pole or mast (lamp, utility)", vec![p("height", 6.0, 0.5, 40.0, "m", "pole height"), p("radius", 0.1, 0.02, 1.0, "m", "pole radius")], false),
        it("hvac_unit", "roof", "Rooftop air-conditioning or ventilation unit", vec![p("length", 1.4, 0.3, 10.0, "m", "length"), p("width", 0.9, 0.3, 10.0, "m", "width"), p("height", 0.9, 0.2, 5.0, "m", "height")], false),
        it("skylight", "roof", "Roof skylight (low block)", vec![p("length", 1.2, 0.3, 10.0, "m", "length"), p("width", 0.9, 0.3, 10.0, "m", "width"), p("height", 0.2, 0.05, 1.5, "m", "height above the base")], false),
        it("parapet_wall", "roof", "Parapet or low wall", vec![p("length", 6.0, 0.3, 100.0, "m", "length"), p("thickness", 0.2, 0.05, 2.0, "m", "thickness"), p("height", 0.6, 0.1, 5.0, "m", "height")], false),
        it("lightning_rod", "roof", "Lightning rod (air terminal)", vec![p("height", 2.5, 0.5, 15.0, "m", "rod height"), p("radius", 0.01, 0.005, 0.1, "m", "rod radius")], false),
        it("bay_window", "building", "Canted bay window with a shed roof, projecting from a wall along local x (outward is local +y)", vec![p("width", 2.4, 0.6, 10.0, "m", "width at the wall"), p("depth", 0.7, 0.2, 3.0, "m", "projection"), p("front_width", 1.4, 0.2, 10.0, "m", "width of the front pane"), p("height", 2.4, 1.0, 8.0, "m", "wall height"), p("roof_pitch_deg", 15.0, 0.0, 60.0, "°", "shed roof pitch")], false),
        it("dormer_shed", "roof", "Shed dormer cut into the roof face under it (origin = front-left corner)", vec![p("width", 2.0, 0.5, 10.0, "m", "width"), p("front_height", 1.2, 0.3, 4.0, "m", "front wall height"), p("roof_pitch_deg", 10.0, 0.0, 40.0, "°", "dormer roof pitch")], true),
        it("dormer_gable", "roof", "Gable dormer cut into the roof face under it (origin = front-left corner)", vec![p("width", 1.6, 0.5, 10.0, "m", "width"), p("front_height", 1.0, 0.3, 4.0, "m", "front wall height"), p("rise", 0.9, 0.2, 4.0, "m", "gable rise"), p("ridge_width", 0.2, 0.01, 5.0, "m", "ridge length")], true),
    ];
    for (name, description, th, tr, cr, ch, months) in TREES {
        let mut i = it(&format!("tree_{name}"), "vegetation", description, vec![
            p("trunk_height", th, 0.0, 30.0, "m", "bare trunk height"), p("trunk_radius", tr, 0.02, 2.0, "m", "trunk radius"),
            p("crown_radius", cr, 0.3, 20.0, "m", "crown radius"), p("crown_height", ch, 0.5, 40.0, "m", "crown height")], false);
        i.transparency_by_month = Some(months);
        v.push(i);
    }
    v
}

fn disc(c: V3, axis: V3, r: f64, t: f64, seg: usize) -> Vec<MeshFace> {
    let n = norm(axis);
    let a = norm(cross(if n[2].abs() > 0.9 { [1.0, 0.0, 0.0] } else { [0.0, 0.0, 1.0] }, n));
    let b = cross(n, a);
    let ring = |off: f64| -> Vec<V3> { (0..seg).map(|k| { let th = k as f64 / seg as f64 * std::f64::consts::TAU; add(add(c, scale(n, off)), add(scale(a, r * th.cos()), scale(b, r * th.sin()))) }).collect() };
    let (back, front) = (ring(-t / 2.0), ring(t / 2.0));
    let mut f = vec![MeshFace { outer: front.clone(), holes: vec![] }, MeshFace { outer: back.iter().rev().copied().collect(), holes: vec![] }];
    for k in 0..seg { let j = (k + 1) % seg; f.push(MeshFace { outer: vec![back[k], back[j], front[j], front[k]], holes: vec![] }); }
    f
}

/// Build the scene kind for a library item. `base_z` is the height of the object's base.
pub fn instantiate(scene: &Scene, item: &str, given: &BTreeMap<String, f64>, at: P2, base_z: Option<f64>, on_face: Option<&str>, rotation_deg: f64) -> Result<(Kind, BTreeMap<String, String>), String> {
    let info = catalog().into_iter().find(|i| i.name == item).ok_or_else(|| format!("no library item '{item}'; see scene_library"))?;
    for k in given.keys() { if !info.params.iter().any(|q| q.name == k) { return Err(format!("{item}: unknown parameter '{k}'")); } }
    let mut val = BTreeMap::new();
    for q in &info.params {
        let v = given.get(q.name).copied().unwrap_or(q.default);
        if !v.is_finite() || v < q.min || v > q.max { return Err(format!("{item}: {} must be between {} and {} {}", q.name, q.min, q.max, q.unit)); }
        val.insert(q.name, v);
    }
    let g = |k: &str| val[k];
    let face = match on_face {
        Some(id) => Some(scene.object(id.split('/').next().unwrap_or("")).and_then(|o| mesh::faces(o).into_iter().find(|f| f.id == id)).ok_or_else(|| format!("no face {id}"))?),
        None => None,
    };
    if info.needs_face && face.is_none() { return Err(format!("{item} needs on_face (the roof face it is cut into)")); }
    let z = match (&face, base_z) {
        (_, Some(z)) => z,
        (Some(f), None) => mesh::plane_z(&f.outer).map(|pz| pz(at)).ok_or("the face is vertical")?,
        _ => 0.0,
    };
    let mut props: BTreeMap<String, String> = BTreeMap::new();
    props.insert("library.item".into(), item.into());
    props.insert("library.params".into(), serde_json::to_string(&val).unwrap_or_default());
    let block = |l: f64, w: f64, h: f64| Kind::Block { center: at, base_z: z, length: l, width: w, height: h, rotation_deg };
    let cyl = |r: f64, h: f64, seg: u32| Kind::Cylinder { center: at, base_z: z, radius: r, height: h, segments: seg };
    let kind = match item {
        "chimney" => block(g("length"), g("width"), g("height")),
        "dormer_vent" => cyl(g("radius"), g("height"), 12),
        "antenna" => cyl(g("radius"), g("height"), 6),
        "pole" => cyl(g("radius"), g("height"), 12),
        "lightning_rod" => cyl(g("radius"), g("height"), 6),
        "hvac_unit" => block(g("length"), g("width"), g("height")),
        "skylight" => block(g("length"), g("width"), g("height")),
        "parapet_wall" => block(g("length"), g("thickness"), g("height")),
        "satellite_dish" => {
            let mut faces: Vec<MeshFace> = vec![];
            let mast = Object { id: "m".into(), name: String::new(), layer: String::new(), kind: cyl(0.03, g("mast_height"), 8), hidden: false, properties: Default::default(), source: None };
            faces.extend(mesh::faces(&mast).into_iter().map(|f| MeshFace { outer: f.outer, holes: vec![] }));
            // The dish looks along the rotation direction (compass: rotation 0 = east of the mast), tilted up by `elevation_deg`.
            let (el, az) = (g("elevation_deg").to_radians(), rotation_deg.to_radians());
            let axis = [el.cos() * az.cos(), el.cos() * az.sin(), el.sin()];
            let centre = [at[0], at[1], z + g("mast_height") + 0.05];
            faces.extend(disc(centre, axis, g("diameter") / 2.0, 0.06, 16));
            Kind::Mesh { faces, opacity: 1.0 }
        }
        "bay_window" => {
            let (w, d, fw) = (g("width"), g("depth"), g("front_width").min(g("width")));
            let (s, c) = rotation_deg.to_radians().sin_cos();
            let fp: Vec<P2> = [[-w / 2.0, 0.0], [w / 2.0, 0.0], [fw / 2.0, d], [-fw / 2.0, d]].iter().map(|q| [at[0] + q[0] * c - q[1] * s, at[1] + q[0] * s + q[1] * c]).collect();
            Kind::Building { footprint: fp, base_z: z, eave_height: g("height"), roof: Roof::Shed { pitch_deg: g("roof_pitch_deg"), facing_deg: (-rotation_deg).rem_euclid(360.0) }, openings: vec![] }
        }
        "dormer_shed" | "dormer_gable" => {
            let f = face.as_ref().ok_or("needs a face")?;
            let (pitch, az) = crate::place::tilt_azimuth(mesh::normal(&f.outer));
            let gable = (item == "dormer_gable").then(|| crate::DormerGable { rise_m: g("rise"), ridge_width_m: g("ridge_width") });
            let roof_pitch = if gable.is_some() { 0.0 } else { g("roof_pitch_deg").min(pitch - 0.5).max(0.0) };
            Kind::Dormer { profile: crate::Dormer { origin: at, base_z: z, width: g("width"), front_height: g("front_height"), facing_deg: az, base_pitch_deg: pitch, roof_pitch_deg: roof_pitch, gable, host_clearance_m: None, parent: on_face.and_then(|id| id.split('/').next()).map(String::from) } }
        }
        t if t.starts_with("tree_") => {
            let months = info.transparency_by_month.ok_or("tree without months")?;
            props.insert("transparency_by_month".into(), months.iter().map(|m| m.to_string()).collect::<Vec<_>>().join(","));
            props.insert("species".into(), t[5..].into());
            Kind::Tree { center: at, base_z: z, trunk_height: g("trunk_height"), trunk_radius: g("trunk_radius"), crown_radius: g("crown_radius"), crown_height: g("crown_height"), transparency: months.iter().sum::<f64>() / 12.0, segments: 16 }
        }
        _ => return Err(format!("library item '{item}' is not implemented")),
    };
    Ok((kind, props))
}

/// Monthly crown transparency stored on an object, if any.
pub fn monthly(o: &Object) -> Option<[f64; 12]> {
    let v: Vec<f64> = o.properties.get("transparency_by_month")?.split(',').filter_map(|x| x.trim().parse().ok()).collect();
    v.try_into().ok()
}

impl Scene {
    /// The scene as it stands in `month` (0 = January): tree crowns take their seasonal transparency.
    pub fn at_month(&self, month: usize) -> Scene {
        let mut s = self.clone();
        for o in &mut s.objects {
            if let (Some(m), Kind::Tree { transparency, .. }) = (monthly(o), &mut o.kind) { *transparency = m[month % 12]; }
        }
        s
    }
}
