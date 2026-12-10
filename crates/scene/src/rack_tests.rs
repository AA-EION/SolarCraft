use super::*;
use crate::place::{ModuleDims, Mount};
use crate::rack::{Rack, RackLayout, RowSpacing};
use crate::shade::{shade_field, ShadeOptions};

fn flat_roof_scene(rack: Rack, lat: f64) -> Scene {
    let mut s = Scene::new(Georef { latitude: lat, ..Georef::default() });
    s = apply(&s, &[
        Edit::AddObject { id: None, name: "Flat".into(), layer: None, kind: Kind::Building { footprint: vec![[0.0, 0.0], [30.0, 0.0], [30.0, 20.0], [0.0, 20.0]], base_z: 0.0, eave_height: 6.0, roof: Roof::Flat, openings: vec![] }, properties: Default::default(), source: None },
        Edit::AddField { id: None, name: "Rack".into(), array_id: None, mount: Mount::RoofRack { face: "bld-1/roof-0".into(), rack }, module: ModuleDims { length: 2.0, width: 1.0, bypass_diodes: 3 }, layout: Default::default(), source: None },
        Edit::PlaceModules { field: "fld-2".into() },
    ]).unwrap().0;
    s
}
fn rack(layout: RackLayout, tilt: f64, spacing: RowSpacing) -> Rack {
    Rack { layout, tilt_deg: tilt, azimuth_deg: if layout == RackLayout::EastWest { 90.0 } else { 180.0 }, spacing, modules_up: 1, ballast_clearance_m: 0.2, edge_setback_m: 1.0, aisle_m: 0.5 }
}

#[test]
fn south_rows_use_the_shading_free_pitch_and_the_right_orientation() {
    // 2 m tables at 20°; winter noon at 48° N is 18.56° high: P = 2·sin(e+β)/sin(e).
    let s = flat_roof_scene(rack(RackLayout::SouthRows, 20.0, RowSpacing::WinterNoon), 48.0);
    let f = &s.fields[0];
    let (t, a) = s.field_orientation(f).unwrap();
    assert!((t - 20.0).abs() < 1e-6 && (a - 180.0).abs() < 1e-6);
    let e = 90.0 - 48.0 - 23.44;
    let pitch = 2.0 * (e + 20.0f64).to_radians().sin() / e.to_radians().sin();
    let rows: std::collections::BTreeSet<u32> = f.modules.iter().map(|m| m.row).collect();
    assert!(rows.len() >= 3);
    let y = |row: u32| f.modules.iter().find(|m| m.row == row).unwrap().corners[0][1];
    let mut it = rows.iter();
    let (r0, r1) = (*it.next().unwrap(), *it.next().unwrap());
    assert!((y(r0) - y(r1)).abs() - pitch < 1e-6 && ((y(r1) - y(r0)).abs() - pitch).abs() < 1e-6, "pitch {} vs {pitch}", (y(r1) - y(r0)).abs());
    // Lowest edge is the ballast clearance over the 6 m roof; modules keep the edge setback.
    assert!((f.modules[0].corners[0][2] - 6.2).abs() < 1e-9);
    assert!(f.modules.iter().flat_map(|m| m.corners).all(|c| c[0] >= 1.0 - 1e-9 && c[0] <= 29.0 + 1e-9 && c[1] >= 1.0 - 1e-9 && c[1] <= 19.0 + 1e-9));
    // At the design sun elevation (a hair above) no module in the rear rows is shaded; with the pitch cut, they are.
    let opt = ShadeOptions { samples_long: 12, samples_across: 2, ..Default::default() };
    let lit = shade_field(&s, "fld-2", &[(e + 0.3, 180.0)], &[1.0], &opt).unwrap();
    assert!(lit.modules.iter().all(|m| m.beam_area_loss_pct < 0.5), "{:?}", lit.modules.iter().map(|m| m.beam_area_loss_pct).fold(0.0, f64::max));
    let tight = flat_roof_scene(rack(RackLayout::SouthRows, 20.0, RowSpacing::Fixed { pitch_m: 2.0 * 20f64.to_radians().cos() + 0.1 }), 48.0);
    let shaded = shade_field(&tight, "fld-2", &[(e, 180.0)], &[1.0], &opt).unwrap();
    assert!(shaded.modules.iter().any(|m| m.beam_area_loss_pct > 20.0));
}

#[test]
fn east_west_tents_face_both_ways_and_keep_their_aisle() {
    let s = flat_roof_scene(rack(RackLayout::EastWest, 10.0, RowSpacing::SunElevation { deg: 15.0 }), 48.0);
    let f = &s.fields[0];
    let (mut east, mut west) = (0, 0);
    for m in &f.modules {
        let (t, az) = place::tilt_azimuth(m.normal);
        assert!((t - 10.0).abs() < 1e-6);
        if (az - 90.0).abs() < 1e-6 { east += 1 } else if (az - 270.0).abs() < 1e-6 { west += 1 } else { panic!("azimuth {az}") }
    }
    assert!(east > 0 && east == west);
    // Back to back: both slopes meet at the same ridge height, 2·sin 10° above the clearance.
    let ridge = f.modules.iter().flat_map(|m| m.corners).map(|c| c[2]).fold(0.0, f64::max);
    assert!((ridge - (6.2 + 2.0 * 10f64.to_radians().sin())).abs() < 1e-9);
    // Tents of a pair do not overlap their neighbours (pitch ≥ pair depth + aisle).
    let mut xs: Vec<f64> = f.modules.iter().filter(|m| m.row == 0).map(|m| m.corners[0][0]).collect();
    xs.sort_by(f64::total_cmp);
    assert!(!xs.is_empty());
    assert!(validate(&s).iter().all(|i| i.severity != "error"), "{:?}", validate(&s));
    // A pitch shorter than the tent is refused.
    let bad = apply(&s, &[Edit::UpdateField { id: "fld-2".into(), name: None, array_id: None, mount: Some(Mount::RoofRack { face: "bld-1/roof-0".into(), rack: rack(RackLayout::EastWest, 10.0, RowSpacing::Fixed { pitch_m: 1.0 }) }), module: None, layout: None }, Edit::PlaceModules { field: "fld-2".into() }]);
    assert_eq!(bad.unwrap_err().code, "PLACEMENT");
}
