use super::*;
use crate::mesh::dot;
use crate::place::{FieldLayout, ModuleDims, Mount};

fn flat_house() -> Scene {
    let e = Edit::AddObject { id: None, name: "House".into(), layer: None, kind: Kind::Building { footprint: vec![[0.0, 0.0], [12.0, 0.0], [12.0, 8.0], [0.0, 8.0]], base_z: 0.0, eave_height: 6.0, roof: Roof::Flat, openings: vec![] }, properties: Default::default(), source: None };
    let f = Edit::AddField { id: None, name: "Roof".into(), array_id: None, mount: Mount::Roof { face: "bld-1/roof-0".into(), standoff: 0.1 }, module: ModuleDims::default(), layout: FieldLayout::default(), source: None };
    apply(&Scene::new(Georef::default()), &[e, f]).unwrap().0
}

fn add(s: &Scene, x: f64, y: f64) -> Result<Scene, EditError> { apply(s, &[Edit::AddModule { field: "fld-2".into(), at: [x, y], portrait: None, rotate_deg: 0.0 }]).map(|r| r.0) }
fn code(r: Result<Scene, EditError>) -> String { r.unwrap_err().code }

#[test]
fn add_module_checks_outline_setback_keepouts_and_overlap() {
    let s = flat_house();
    let s = add(&s, 6.0, 4.0).unwrap();
    let m = &s.fields[0].modules[0];
    assert_eq!(m.id, "fld-2/m0000");
    let c = m.center();
    assert!((c[0] - 6.0).abs() < 1e-9 && (c[1] - 4.0).abs() < 1e-9 && (c[2] - 6.1).abs() < 1e-9);
    assert!(m.portrait && (m.corners[1][0] - m.corners[0][0] - 1.134).abs() < 1e-9 && (m.corners[3][1] - m.corners[0][1] - 1.722).abs() < 1e-9);
    // Next to it with the module gap: allowed; overlapping: refused.
    let s = add(&s, 6.0 + 1.134 + 0.02, 4.0).unwrap();
    assert_eq!(s.fields[0].modules[1].id, "fld-2/m0001");
    assert_eq!(code(add(&s, 6.5, 4.0)), "MODULE_OVERLAP");
    // The new module follows the orientation of the neighbours (here portrait) and joins their row.
    assert_eq!((s.fields[0].modules[1].row, s.fields[0].modules[1].col), (s.fields[0].modules[0].row, 1));
    // Edge setback 0.4 m: centre 0.9 puts the edge at 0.333.
    assert_eq!(code(add(&s, 0.9, 4.0)), "MODULE_OUTSIDE");
    assert!(add(&s, 1.0, 4.0).is_ok());
    assert_eq!(code(add(&s, 30.0, 4.0)), "MODULE_OUTSIDE");
    // An object standing on the roof keeps modules 0.3 m away.
    let chimney = Edit::AddObject { id: None, name: "Chimney".into(), layer: None, kind: Kind::Block { center: [9.0, 6.0], base_z: 6.0, length: 0.8, width: 0.8, height: 3.0, rotation_deg: 0.0 }, properties: Default::default(), source: None };
    let with = apply(&s, &[chimney]).unwrap().0;
    assert_eq!(code(add(&with, 9.0, 6.0)), "MODULE_KEEPOUT");
    assert_eq!(code(add(&with, 9.0, 6.0 - 0.4 - 0.861 + 0.2)), "MODULE_KEEPOUT");
    assert!(add(&with, 9.0, 6.0 - 0.4 - 0.861 - 0.4).is_ok());
    // Landscape and rotation are honoured.
    let ls = apply(&s, &[Edit::AddModule { field: "fld-2".into(), at: [3.0, 2.0], portrait: Some(false), rotate_deg: 0.0 }]).unwrap().0;
    let m = ls.fields[0].modules.last().unwrap();
    assert!(!m.portrait && (m.corners[1][0] - m.corners[0][0] - 1.722).abs() < 1e-9);
    let rot = apply(&s, &[Edit::AddModule { field: "fld-2".into(), at: [3.0, 2.0], portrait: None, rotate_deg: 90.0 }]).unwrap().0;
    let m = rot.fields[0].modules.last().unwrap();
    assert!((m.corners[1][1] - m.corners[0][1] - 1.134).abs() < 1e-9 || (m.corners[1][1] - m.corners[0][1]).abs() > 1.0, "{:?}", m.corners);
    assert!(validate(&rot).iter().all(|i| i.severity != "error"), "{:?}", validate(&rot));
}

#[test]
fn move_and_rotate_one_module_keep_strings_lengths_and_refuse_collisions() {
    let mut s = flat_house();
    for x in [3.0, 4.2, 5.4] { s = add(&s, x, 4.0).unwrap(); }
    // Strings are cleared on add; route and then move.
    let (s, _) = apply(&s, &[Edit::RouteStrings { field: "fld-2".into(), modules_per_string: 3, inverter_at: Some([0.0, 0.0, 6.0]) }]).unwrap();
    let before = s.fields[0].strings[0].clone();
    let (moved, touched) = apply(&s, &[Edit::MoveModule { field: "fld-2".into(), module: "fld-2/m0002".into(), to: None, dx: 0.0, dy: 2.0, rotate_deg: 0.0 }]).unwrap();
    assert!(touched.contains(&"fld-2/m0002".into()));
    let c = moved.fields[0].modules[2].center();
    assert!((c[0] - 5.4).abs() < 1e-9 && (c[1] - 6.0).abs() < 1e-9 && (c[2] - 6.1).abs() < 1e-9);
    assert!(moved.fields[0].strings[0].jumper_m > before.jumper_m && moved.fields[0].strings[0].modules == before.modules);
    // To an absolute point, with rotation: the corners rotate about the centre in the plane.
    let (rot, _) = apply(&s, &[Edit::MoveModule { field: "fld-2".into(), module: "fld-2/m0001".into(), to: Some([4.2, 6.0]), dx: 0.0, dy: 0.0, rotate_deg: 90.0 }]).unwrap();
    let m = &rot.fields[0].modules[1];
    assert!((m.center()[1] - 6.0).abs() < 1e-9);
    assert!((m.corners[1][1] - m.corners[0][1]).abs() > 1.1 && (m.corners[1][0] - m.corners[0][0]).abs() < 1e-9, "{:?}", m.corners);
    // Collisions and edges are refused; the original scene is unchanged (a transaction).
    let bad = |dx: f64, dy: f64| apply(&s, &[Edit::MoveModule { field: "fld-2".into(), module: "fld-2/m0002".into(), to: None, dx, dy, rotate_deg: 0.0 }]).unwrap_err();
    assert_eq!(bad(-1.2, 0.0).code, "MODULE_OVERLAP");
    assert_eq!(bad(20.0, 0.0).code, "MODULE_OUTSIDE");
    assert_eq!(apply(&s, &[Edit::MoveModule { field: "fld-2".into(), module: "nope".into(), to: None, dx: 0.0, dy: 0.0, rotate_deg: 0.0 }]).unwrap_err().code, "NOT_FOUND");
    // Moving a module a little in place never collides with itself.
    assert!(apply(&s, &[Edit::MoveModule { field: "fld-2".into(), module: "fld-2/m0002".into(), to: None, dx: 0.01, dy: 0.0, rotate_deg: 5.0 }]).is_ok());
}

#[test]
fn rack_and_ground_modules_follow_the_neighbours_plane() {
    let g = Edit::AddField { id: None, name: "Rows".into(), array_id: None, mount: Mount::Ground { origin: [0.0, 0.0], azimuth_deg: 180.0, tilt_deg: 20.0, rows: 1, tables_per_row: 1, modules_across: 2, modules_up: 1, row_pitch: 5.0, table_gap: 0.5, clearance: 0.5, terrain: None }, module: ModuleDims { length: 2.0, width: 1.0, bypass_diodes: 3 }, layout: FieldLayout { orientation: solarcraft_geometry::layout::Orientation::Portrait, gap_x: 0.0, gap_y: 0.0, setback: 0.0, obstacle_clearance: 0.0, rules: None }, source: None };
    let s = apply(&Scene::new(Georef::default()), &[g.clone(), Edit::PlaceModules { field: "fld-1".into() }]).unwrap().0;
    assert_eq!(s.fields[0].modules.len(), 2);
    let (s2, _) = apply(&s, &[Edit::AddModule { field: "fld-1".into(), at: [3.0, -0.5], portrait: None, rotate_deg: 0.0 }]).unwrap();
    let (a, b) = (&s2.fields[0].modules[0], &s2.fields[0].modules[2]);
    assert!((dot(a.normal, b.normal) - 1.0).abs() < 1e-9);
    assert_eq!(b.id, "fld-1/m0002");
    assert_eq!(apply(&s, &[Edit::AddModule { field: "fld-1".into(), at: [0.5, -0.5], portrait: None, rotate_deg: 0.0 }]).unwrap_err().code, "MODULE_OVERLAP");
    // An empty ground field has no plane to follow.
    let empty = apply(&Scene::new(Georef::default()), &[g]).unwrap().0;
    assert_eq!(apply(&empty, &[Edit::AddModule { field: "fld-1".into(), at: [0.0, 0.0], portrait: None, rotate_deg: 0.0 }]).unwrap_err().code, "NO_MODULES");
}

#[test]
fn selection_by_id_and_rectangle() {
    let mut s = flat_house();
    for (x, y) in [(3.0, 2.0), (4.2, 2.0), (3.0, 4.5), (9.0, 6.0)] { s = add(&s, x, y).unwrap(); }
    let r = manual::select(&s, &[], Some([2.0, 1.0, 5.0, 3.5]), false, None).unwrap();
    assert_eq!(r.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(), ["fld-2/m0000", "fld-2/m0001"]);
    // A rectangle that only clips the third module selects it only in `intersect` mode.
    assert!(manual::select(&s, &[], Some([2.0, 1.0, 5.0, 3.8]), false, None).unwrap().len() == 2);
    assert_eq!(manual::select(&s, &[], Some([2.0, 1.0, 5.0, 3.8]), true, None).unwrap().len(), 3);
    let by_id = manual::select(&s, &["fld-2/m0003".into(), "fld-2/m0000".into()], None, false, Some("fld-2")).unwrap();
    assert_eq!(by_id.len(), 2);
    let both = manual::select(&s, &["fld-2/m0003".into(), "fld-2/m0000".into()], Some([0.0, 0.0, 5.0, 5.0]), false, None).unwrap();
    assert_eq!(both.len(), 1);
    assert!(manual::select(&s, &["x/m1".into()], None, false, None).is_err());
    assert!(manual::select(&s, &[], None, false, None).unwrap().is_empty());
}

#[test]
fn roof_outline_vertex_edits_are_validated_and_repair_fields() {
    let mut s = flat_house();
    for (x, y) in [(3.0, 2.0), (3.0, 6.2), (9.0, 6.2)] { s = add(&s, x, y).unwrap(); }
    let (s, _) = apply(&s, &[Edit::RouteStrings { field: "fld-2".into(), modules_per_string: 3, inverter_at: None }]).unwrap();
    // Pull the north-east corner down to y = 5: the two northern modules fall off the roof, the strings are cleared.
    let (moved, touched) = apply(&s, &[Edit::MoveVertex { id: "bld-1".into(), index: 2, to: [12.0, 5.0] }, Edit::MoveVertex { id: "bld-1".into(), index: 3, to: [0.0, 5.0] }]).unwrap();
    assert!(touched.contains(&"fld-2".into()));
    assert_eq!(moved.fields[0].modules.len(), 1);
    assert!(moved.fields[0].strings.is_empty());
    assert!(validate(&moved).iter().all(|i| i.severity != "error"), "{:?}", validate(&moved));
    // Insert a corner at the midpoint (default) and then drag it out; delete it again.
    let (ins, _) = apply(&s, &[Edit::InsertVertex { id: "bld-1".into(), index: 1, at: None }]).unwrap();
    let Kind::Building { footprint, .. } = &ins.object("bld-1").unwrap().kind else { panic!() };
    assert_eq!((footprint.len(), footprint[2]), (5, [12.0, 4.0]));
    assert_eq!(ins.fields[0].modules.len(), 3, "no module is lost by an extra collinear corner");
    let (l, _) = apply(&ins, &[Edit::MoveVertex { id: "bld-1".into(), index: 2, to: [14.0, 4.0] }]).unwrap();
    assert!(validate(&l).iter().all(|i| i.severity != "error"));
    let (back, _) = apply(&l, &[Edit::DeleteVertex { id: "bld-1".into(), index: 2 }]).unwrap();
    let Kind::Building { footprint, .. } = &back.object("bld-1").unwrap().kind else { panic!() };
    assert_eq!(footprint.len(), 4);
    // Invalid edits are refused with a reason and change nothing.
    let err = |e: Edit| apply(&s, &[e]).unwrap_err().code;
    assert_eq!(err(Edit::MoveVertex { id: "bld-1".into(), index: 2, to: [0.0, -3.0] }), "FOOTPRINT"); // crosses itself
    assert_eq!(err(Edit::MoveVertex { id: "bld-1".into(), index: 9, to: [1.0, 1.0] }), "INVALID_ARGUMENT");
    assert_eq!(err(Edit::MoveVertex { id: "bld-1".into(), index: 1, to: [0.01, 0.0] }), "FOOTPRINT");
    assert_eq!(err(Edit::MoveVertex { id: "nope".into(), index: 0, to: [1.0, 1.0] }), "NOT_FOUND");
    let tri = apply(&s, &[Edit::DeleteVertex { id: "bld-1".into(), index: 3 }]).unwrap().0;
    assert_eq!(apply(&tri, &[Edit::DeleteVertex { id: "bld-1".into(), index: 0 }]).unwrap_err().code, "FOOTPRINT");
    // Rectangular-only roofs refuse a skewed outline; openings must stay inside.
    let g = apply(&Scene::new(Georef::default()), &[Edit::AddObject { id: None, name: "H".into(), layer: None, kind: Kind::Building { footprint: vec![[0.0, 0.0], [12.0, 0.0], [12.0, 8.0], [0.0, 8.0]], base_z: 0.0, eave_height: 6.0, roof: Roof::Gable { pitch_deg: 30.0 }, openings: vec![] }, properties: Default::default(), source: None }]).unwrap().0;
    assert_eq!(apply(&g, &[Edit::MoveVertex { id: "bld-1".into(), index: 2, to: [13.0, 9.0] }]).unwrap_err().code, "ROOF_SHAPE");
    // A rectangle moved as a whole keeps a gable valid, but a single corner does not.
    assert!(apply(&g, &[Edit::MoveVertex { id: "bld-1".into(), index: 0, to: [0.0, 0.0] }]).is_ok());
    // Openings must stay inside the outline.
    let with_opening = apply(&Scene::new(Georef::default()), &[Edit::AddObject { id: None, name: "H".into(), layer: None, kind: Kind::Building { footprint: vec![[0.0, 0.0], [12.0, 0.0], [12.0, 8.0], [0.0, 8.0]], base_z: 0.0, eave_height: 6.0, roof: Roof::Flat, openings: vec![vec![[9.0, 5.0], [10.0, 5.0], [10.0, 6.0], [9.0, 6.0]]] }, properties: Default::default(), source: None }]).unwrap().0;
    assert_eq!(apply(&with_opening, &[Edit::MoveVertex { id: "bld-1".into(), index: 2, to: [8.0, 8.0] }]).unwrap_err().code, "OPENING_OUTSIDE");
    // A locked layer refuses the edit.
    let locked = apply(&s, &[Edit::SetLayer { name: "default".into(), visible: None, locked: Some(true) }]).unwrap().0;
    assert_eq!(apply(&locked, &[Edit::MoveVertex { id: "bld-1".into(), index: 2, to: [12.0, 7.0] }]).unwrap_err().code, "LAYER_LOCKED");
}

#[test]
fn removed_module_ids_are_never_reissued() {
    let s = add(&add(&flat_house(), 6.0, 4.0).unwrap(), 6.0 + 1.134 + 0.02, 4.0).unwrap();
    let (s, _) = apply(&s, &[Edit::RemoveModules { field: "fld-2".into(), modules: vec!["fld-2/m0001".into()] }]).unwrap();
    let s = add(&s, 6.0 + 1.134 + 0.02, 4.0).unwrap();
    assert_eq!(s.fields[0].modules[1].id, "fld-2/m0002");
    // The counter survives a save and reload.
    let back: Scene = serde_json::from_str(&serde_json::to_string(&s).unwrap()).unwrap();
    assert_eq!(back.fields[0].next_module_index(), 3);
}
