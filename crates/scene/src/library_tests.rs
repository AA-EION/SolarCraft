use super::*;
use crate::shade::{shade_field, ShadeOptions};

fn lib(item: &str, at: P2, params: &[(&str, f64)]) -> Edit {
    Edit::AddFromLibrary { item: item.into(), params: params.iter().map(|(k, v)| (k.to_string(), *v)).collect(), at, base_z: None, on_face: None, rotation_deg: 0.0, name: None, layer: None }
}

#[test]
fn every_library_item_inserts_as_a_valid_object() {
    let house = Edit::AddObject { id: None, name: "H".into(), layer: None, kind: Kind::Building { footprint: vec![[0.0, 0.0], [12.0, 0.0], [12.0, 8.0], [0.0, 8.0]], base_z: 0.0, eave_height: 5.0, roof: Roof::Gable { pitch_deg: 35.0 }, openings: vec![] }, properties: Default::default(), source: None };
    let mut s = apply(&Scene::new(Georef::default()), &[house]).unwrap().0;
    let items = library::catalog();
    assert!(items.len() >= 17 && items.iter().any(|i| i.category == "vegetation"));
    for (k, it) in items.iter().enumerate() {
        let mut e = lib(&it.name, [3.0 + k as f64 * 0.01, 2.0], &[]);
        if it.needs_face { if let Edit::AddFromLibrary { on_face, at, .. } = &mut e { *on_face = Some("bld-1/roof-0".into()); *at = [5.0, 1.0]; } }
        if it.name == "bay_window" || it.name.starts_with("tree") { if let Edit::AddFromLibrary { at, .. } = &mut e { *at = [30.0 + k as f64 * 15.0, 20.0]; } }
        s = apply(&s, &[e]).unwrap_or_else(|x| panic!("{}: {x}", it.name)).0;
    }
    assert_eq!(s.objects.len(), items.len() + 1);
    for o in s.objects.iter().filter(|o| !matches!(o.kind, Kind::Mesh { .. })) {
        let c = mesh::check_solid(&mesh::faces(o));
        assert_eq!((c.boundary_edges, c.incoherent_edges), (0, 0), "{} {}", o.id, o.name);
    }
    assert!(validate(&s).iter().all(|i| i.severity != "error"), "{:?}", validate(&s));
    // Parameters are checked and range-limited.
    assert_eq!(apply(&s, &[lib("chimney", [1.0, 1.0], &[("height", 99.0)])]).unwrap_err().code, "LIBRARY");
    assert_eq!(apply(&s, &[lib("chimney", [1.0, 1.0], &[("bogus", 1.0)])]).unwrap_err().code, "LIBRARY");
    assert_eq!(apply(&s, &[lib("nope", [1.0, 1.0], &[])]).unwrap_err().code, "LIBRARY");
    // A chimney of 2 m height stands on the ground at the given point and keeps the library name in its properties.
    let c = apply(&Scene::new(Georef::default()), &[lib("chimney", [0.0, 0.0], &[("height", 2.0)])]).unwrap().0;
    assert_eq!(c.objects[0].id, "blk-1");
    assert_eq!(c.objects[0].properties["library.item"], "chimney");
}

#[test]
fn deciduous_trees_shade_less_in_summer_than_in_winter_and_pines_stay_dense() {
    let mut s = apply(&Scene::new(Georef::default()), &[lib("tree_oak", [0.0, -8.0], &[("crown_radius", 4.0), ("crown_height", 8.0), ("trunk_height", 2.0)]), lib("tree_pine", [30.0, -8.0], &[])]).unwrap().0;
    let m = library::monthly(&s.objects[0]).unwrap();
    assert!(m[0] > m[6] + 0.5);
    let Kind::Tree { transparency, .. } = s.objects[0].kind else { panic!() };
    assert!((transparency - m.iter().sum::<f64>() / 12.0).abs() < 1e-12);
    s = apply(&s, &[Edit::AddField { id: None, name: "G".into(), array_id: None, mount: crate::place::Mount::Ground { origin: [-0.5, 0.0], azimuth_deg: 180.0, tilt_deg: 0.0, rows: 1, tables_per_row: 1, modules_across: 1, modules_up: 1, row_pitch: 5.0, table_gap: 0.5, clearance: 0.5, terrain: None }, module: Default::default(), layout: Default::default(), source: None }, Edit::PlaceModules { field: "fld-3".into() }]).unwrap().0;
    let beam = |s: &Scene| shade_field(s, "fld-3", &[(30.0, 180.0)], &[1.0], &ShadeOptions::default()).unwrap().beam_area[0] as f64;
    let (jan, jul) = (beam(&s.at_month(0)), beam(&s.at_month(6)));
    assert!((jan - m[0]).abs() < 0.03 && (jul - m[6]).abs() < 0.03, "{jan} {jul}");
    assert_eq!(s.at_month(3).objects[1].kind, s.objects[1].kind, "evergreen crowns keep their transparency");
}
