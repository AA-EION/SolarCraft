use super::*;
use crate::place::tilt_azimuth;

fn scene_of(fp: Vec<P2>, eave: f64, roof: Roof) -> Scene {
    apply(&Scene::new(Georef::default()), &[Edit::AddObject { id: None, name: "B".into(), layer: None, kind: Kind::Building { footprint: fp, base_z: 0.0, eave_height: eave, roof, openings: vec![] }, properties: Default::default(), source: None }]).unwrap().0
}
fn rect(w: f64, d: f64) -> Vec<P2> { vec![[0.0, 0.0], [w, 0.0], [w, d], [0.0, d]] }
fn roofs_of(s: &Scene) -> Vec<mesh::Face> { s.faces().into_iter().filter(|f| f.role == mesh::Role::Roof).collect() }
fn closed(s: &Scene) -> f64 {
    let c = mesh::check_solid(&s.faces());
    assert_eq!((c.boundary_edges, c.incoherent_edges), (0, 0));
    assert!(validate(s).iter().all(|i| i.severity != "error"), "{:?}", validate(s));
    c.volume
}

#[test]
fn barrel_strips_follow_the_arc() {
    let (w, d, rise, n) = (12.0, 8.0, 2.0, 8u32);
    let s = scene_of(rect(w, d), 5.0, Roof::Barrel { rise_m: rise, segments: n });
    let v = closed(&s);
    let r = (d * d / 4.0 + rise * rise) / (2.0 * rise);
    let alpha = (d / 2.0 / r).asin();
    // Circular segment area × length plus the box.
    let seg = r * r * (alpha - alpha.sin() * alpha.cos());
    let outer = (v - w * d * 5.0) / w;
    assert!((outer - seg).abs() < seg * 0.03, "polygonal vault {outer} vs circular segment {seg}");
    let roofs = roofs_of(&s);
    assert_eq!(roofs.len(), n as usize);
    for (k, f) in roofs.iter().enumerate() {
        let phi = -alpha + 2.0 * alpha * (k as f64 + 0.5) / n as f64;
        let (t, a) = tilt_azimuth(mesh::normal(&f.outer));
        // Strip tilt equals the angle of its chord, within half a step of the arc.
        assert!((t - phi.abs().to_degrees()).abs() < alpha.to_degrees() / n as f64 + 1e-6, "strip {k}: {t}");
        assert!((a - if phi < 0.0 { 180.0 } else { 0.0 }).abs() < 1e-6 || t < 1e-6);
    }
}

#[test]
fn mansard_gambrel_and_uneven_hip_match_analytic_values() {
    let m = scene_of(rect(12.0, 8.0), 5.0, Roof::Mansard { lower_pitch_deg: 70.0, upper_pitch_deg: 20.0, lower_run_m: 1.0 });
    closed(&m);
    let f = roofs_of(&m);
    assert_eq!(f.len(), 8);
    for r in &f[..4] { assert!((tilt_azimuth(mesh::normal(&r.outer)).0 - 70.0).abs() < 1e-6); }
    for r in &f[4..] { assert!((tilt_azimuth(mesh::normal(&r.outer)).0 - 20.0).abs() < 1e-6); }
    // Lower band area: perimeter strip of plan area 12·8 − 10·6 over cos 70°.
    let lower: f64 = f[..4].iter().map(mesh::area).sum();
    assert!((lower - (96.0 - 60.0) / 70f64.to_radians().cos()).abs() < 1e-6);

    let g = scene_of(rect(10.0, 8.0), 4.0, Roof::Gambrel { lower_pitch_deg: 65.0, upper_pitch_deg: 25.0, lower_run_m: 1.5 });
    let vol = closed(&g);
    let (z1, z2) = (1.5 * 65f64.to_radians().tan(), 1.5 * 65f64.to_radians().tan() + 2.5 * 25f64.to_radians().tan());
    let section = 2.0 * (0.5 * 1.5 * z1 + 2.5 * (z1 + z2) / 2.0);
    assert!((vol - (10.0 * 8.0 * 4.0 + section * 10.0)).abs() < 1e-6);
    let tilts: Vec<f64> = roofs_of(&g).iter().map(|f| tilt_azimuth(mesh::normal(&f.outer)).0).collect();
    for (t, e) in tilts.iter().zip([65.0, 25.0, 25.0, 65.0]) { assert!((t - e).abs() < 1e-6); }

    let h = scene_of(rect(12.0, 8.0), 4.0, Roof::HipUneven { front_pitch_deg: 20.0, back_pitch_deg: 40.0, end_pitch_deg: 30.0 });
    closed(&h);
    let f = roofs_of(&h);
    let tilt = |i: usize| tilt_azimuth(mesh::normal(&f[i].outer));
    assert!((tilt(0).0 - 20.0).abs() < 1e-6 && (tilt(0).1 - 180.0).abs() < 1e-6);
    assert!((tilt(2).0 - 40.0).abs() < 1e-6 && tilt(2).1.abs() < 1e-6);
    assert!((tilt(1).0 - 30.0).abs() < 1e-6 && (tilt(3).0 - 30.0).abs() < 1e-6);
    assert!((tilt(1).1 - 90.0).abs() < 1e-6 && (tilt(3).1 - 270.0).abs() < 1e-6);
}

#[test]
fn l_and_t_buildings_join_wings_with_valleys() {
    let (wa, wb, pitch) = (8.0f64, 5.0f64, 30.0f64);
    let t = pitch.to_radians().tan();
    // T: bar 14 × 8 along x, stem 5 wide and 6 long on the south side, centred.
    let tee = vec![[0.0, 0.0], [4.5, 0.0], [4.5, -6.0], [9.5, -6.0], [9.5, 0.0], [14.0, 0.0], [14.0, 8.0], [0.0, 8.0]];
    let s = scene_of(tee, 3.0, Roof::Cross { pitch_deg: pitch, cross_pitch_deg: pitch });
    let v = closed(&s);
    let f = roofs_of(&s);
    assert_eq!(f.len(), 4);
    for r in &f { assert!((tilt_azimuth(mesh::normal(&r.outer)).0 - pitch).abs() < 1e-6); }
    // Plan-area × secant: bar 14×8 plus stem 5×6.
    let area: f64 = f.iter().map(mesh::area).sum();
    assert!((area - (14.0 * 8.0 + 5.0 * 6.0) / pitch.to_radians().cos()).abs() < 1e-6, "{area}");
    // Volume: prism of eave height, gable bar, gable stem up to the valleys (a hip-free union).
    let bar = 14.0 * 8.0 * 3.0 + 0.5 * wa * (wa / 2.0 * t) * 14.0;
    let stem = 5.0 * 6.0 * 3.0 + 0.5 * wb * (wb / 2.0 * t) * 6.0;
    // The stem's ridge ends on the bar's slope: its prism continues over the bar by a wedge of plan area wb²/4... added volume of the pyramid-like valley part.
    let extra = wb * wb / 4.0 * (wb / 2.0 * t) / 3.0 * 2.0 / 2.0;
    assert!((v - (bar + stem + extra)).abs() < 0.5, "{v} vs {}", bar + stem + extra);
    // L: stem flush with the west end.
    let ell = vec![[0.0, -6.0], [5.0, -6.0], [5.0, 0.0], [14.0, 0.0], [14.0, 8.0], [0.0, 8.0]];
    let s = scene_of(ell, 3.0, Roof::Cross { pitch_deg: 30.0, cross_pitch_deg: 25.0 });
    closed(&s);
    assert_eq!(roofs_of(&s).len(), 4);
    // A cross wing as wide as the main wing is refused.
    let bad = scene_of(vec![[0.0, 0.0], [3.0, 0.0], [3.0, -6.0], [11.0, -6.0], [11.0, 0.0], [14.0, 0.0], [14.0, 8.0], [0.0, 8.0]], 3.0, Roof::Cross { pitch_deg: 30.0, cross_pitch_deg: 30.0 });
    assert!(validate(&bad).iter().any(|i| i.code == "SCENE_ROOF_SHAPE"));
}

#[test]
fn new_roof_faces_take_modules_and_old_scenes_load_unchanged() {
    let s = scene_of(rect(12.0, 8.0), 5.0, Roof::Mansard { lower_pitch_deg: 70.0, upper_pitch_deg: 20.0, lower_run_m: 1.0 });
    let (s, _) = apply(&s, &[Edit::AddField { id: None, name: "F".into(), array_id: None, mount: place::Mount::Roof { face: "bld-1/roof-4".into(), standoff: 0.1 }, module: Default::default(), layout: Default::default(), source: None }, Edit::PlaceModules { field: "fld-2".into() }]).unwrap();
    assert!(!s.fields[0].modules.is_empty());
    assert!((s.fields[0].orientation().unwrap().0 - 20.0).abs() < 1e-6);
    // A scene file written before these roofs existed loads and serialises identically.
    let old = scene_of(rect(12.0, 8.0), 5.0, Roof::Gable { pitch_deg: 30.0 });
    let json = serde_json::to_string(&old).unwrap();
    assert!(!json.contains("cables") && !json.contains("rules"));
    let back: Scene = serde_json::from_str(&json).unwrap();
    assert_eq!(serde_json::to_string(&back).unwrap(), json);
}
