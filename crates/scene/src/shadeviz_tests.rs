use super::*;
use crate::place::{ModuleDims, Mount};
use crate::shade::ShadeOptions;
use crate::shadeviz::{heatmap_png, heatmap_svg, shade_frames, shade_frequency};

fn roof_with_block() -> Scene {
    let mut s = apply(&Scene::new(Georef::default()), &[
        Edit::AddObject { id: None, name: "Flat".into(), layer: None, kind: Kind::Building { footprint: vec![[0.0, 0.0], [20.0, 0.0], [20.0, 10.0], [0.0, 10.0]], base_z: 0.0, eave_height: 5.0, roof: Roof::Flat, openings: vec![] }, properties: Default::default(), source: None },
        Edit::AddObject { id: None, name: "Box".into(), layer: None, kind: Kind::Block { center: [10.0, 5.0], base_z: 5.0, length: 1.0, width: 1.0, height: 2.0, rotation_deg: 0.0 }, properties: Default::default(), source: None },
        Edit::AddField { id: None, name: "F".into(), array_id: None, mount: Mount::Roof { face: "bld-1/roof-0".into(), standoff: 0.1 }, module: ModuleDims { length: 1.0, width: 1.0, bypass_diodes: 1 }, layout: Default::default(), source: None },
    ]).unwrap().0;
    // Two hand-placed modules: one 1.5 m north of the box (inside its noon shadow), one 4 m to the east.
    let m = |id: &str, x: f64, y: f64| crate::place::PlacedModule { id: id.into(), corners: [[x, y, 5.1], [x + 1.0, y, 5.1], [x + 1.0, y + 1.0, 5.1], [x, y + 1.0, 5.1]], normal: [0.0, 0.0, 1.0], row: 0, col: 0, portrait: true, string: None };
    s = apply(&s, &[Edit::RestorePlacement { field: "fld-3".into(), modules: vec![m("a", 9.5, 5.6), m("b", 14.0, 5.0)], strings: vec![], inverter_at: None }]).unwrap().0;
    s
}

#[test]
fn frames_hold_shadow_polygons_and_module_fractions() {
    let s = roof_with_block();
    let opt = ShadeOptions::default();
    let f = shade_frames(&s, &[("noon".into(), 45.0, 180.0), ("night".into(), -5.0, 0.0), ("east".into(), 30.0, 90.0)], &opt);
    // Sun due south at 45°: the box (top at 2 m) throws a shadow 2 m north of its north edge.
    let tip = f[0].shadows.iter().filter(|p| p.face == "bld-1/roof-0").flat_map(|p| p.points.iter()).map(|p| p[1]).fold(f64::MIN, f64::max);
    assert!((tip - (5.5 + 2.0)).abs() < 1e-6, "shadow tip {tip}");
    assert!(f[0].shadows.iter().all(|p| p.opacity == 1.0 && p.points.iter().all(|q| (q[2] - 5.0).abs() < 1e-6)));
    let frac = |fr: &shadeviz::ShadeFrame, id: &str| fr.modules.iter().find(|m| m.id.ends_with(id)).map_or(0.0, |m| m.shaded_fraction);
    assert!(frac(&f[0], "/a") > 0.99 && frac(&f[0], "/b") == 0.0);
    assert!(f[1].shadows.is_empty() && f[1].modules.is_empty());
    // Sun in the east: the shadow runs west, the module north of the box is lit.
    assert!(frac(&f[2], "/a") < 0.01);
    let tip_w = f[2].shadows.iter().flat_map(|p| p.points.iter()).map(|p| p[0]).fold(f64::MAX, f64::min);
    assert!(tip_w < 10.0 - 0.5 - 3.0, "{tip_w}");
}

#[test]
fn frequency_counts_shaded_hours_per_month_and_heatmap_exports() {
    let s = roof_with_block();
    let suns: Vec<(usize, f64, f64)> = vec![(0, 45.0, 180.0), (0, 45.0, 180.0), (0, 60.0, 180.0), (2, 45.0, 180.0), (2, 30.0, 90.0), (5, -3.0, 0.0)];
    let fq = shade_frequency(&s, &suns, 0.05, &ShadeOptions { bin_deg: 0.5, ..Default::default() });
    let a = fq.iter().find(|m| m.id.ends_with("/a")).unwrap();
    assert_eq!((a.shaded_hours[0], a.shaded_hours[2], a.shaded_hours[5]), (3.0, 1.0, 0.0));
    assert_eq!(a.total_shaded_hours, 4.0);
    assert_eq!(fq.iter().find(|m| m.id.ends_with("/b")).unwrap().total_shaded_hours, 0.0);
    let losses: std::collections::HashMap<String, f64> = [("fld-3/a".to_string(), 12.0)].into();
    let svg = heatmap_svg(&s, &losses, "Annual loss");
    assert_eq!(svg.matches("<polygon").count(), 1 + 2, "building floor plan + two modules");
    assert!(svg.contains("12.00 %"));
    let png = heatmap_png(&s, &losses, 320, 200);
    assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n");
}
