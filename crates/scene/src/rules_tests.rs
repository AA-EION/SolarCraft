use super::*;
use crate::place::{FieldLayout, ModuleDims, Mount};
use crate::rules::{PathDir, PathRule, RuleSet};

fn house(roof: Roof, fp: Vec<P2>) -> Scene {
    apply(&Scene::new(Georef::default()), &[Edit::AddObject { id: None, name: "H".into(), layer: None, kind: Kind::Building { footprint: fp, base_z: 0.0, eave_height: 5.0, roof, openings: vec![] }, properties: Default::default(), source: None }]).unwrap().0
}
fn field(s: &Scene, face: &str, rules: Option<RuleSet>) -> Scene {
    apply(s, &[Edit::AddField { id: None, name: "F".into(), array_id: None, mount: Mount::Roof { face: face.into(), standoff: 0.1 }, module: ModuleDims { length: 1.7, width: 1.0, bypass_diodes: 3 }, layout: FieldLayout { rules, setback: 0.1, ..FieldLayout::default() }, source: None }, Edit::PlaceModules { field: "fld-2".into() }]).unwrap().0
}

#[test]
fn residential_preset_keeps_ridge_hip_and_valley_distances_and_reports_violations() {
    let h = house(Roof::Hip { pitch_deg: 30.0 }, vec![[0.0, 0.0], [14.0, 0.0], [14.0, 9.0], [0.0, 9.0]]);
    let kinds = rules::classify_edges(&h, &h.faces().into_iter().find(|f| f.id == "bld-1/roof-0").unwrap());
    assert_eq!(kinds, vec![rules::EdgeKind::Eave, rules::EdgeKind::Hip, rules::EdgeKind::Ridge, rules::EdgeKind::Hip]);
    let plain = field(&h, "bld-1/roof-0", None);
    let ruled = field(&h, "bld-1/roof-0", RuleSet::preset("generic_ifc_residential"));
    assert!(ruled.fields[0].modules.len() < plain.fields[0].modules.len());
    let c = rules::check(&ruled, &ruled.fields[0]).unwrap().unwrap();
    assert!(c.compliant, "{:?}", c.violations);
    // The plain placement breaks the same rules, and the violations name the module and the rule.
    let mut checked = plain.clone();
    checked.fields[0].layout.rules = RuleSet::preset("generic_ifc_residential");
    let c = rules::check(&checked, &checked.fields[0]).unwrap().unwrap();
    assert!(!c.compliant && c.violations.iter().any(|v| v.rule == "hip_clearance" && v.actual_m < v.required_m));
    assert!(validate(&checked).iter().any(|i| i.code == "SCENE_FIRE_RULE" && i.subject == "fld-2"));
    assert!(validate(&ruled).iter().all(|i| i.code != "SCENE_FIRE_RULE"));
    // Fields without rules serialise exactly as before.
    assert!(!serde_json::to_string(&plain).unwrap().contains("rules"));
}

#[test]
fn large_roof_preset_cuts_access_pathways() {
    let s = house(Roof::Flat, vec![[0.0, 0.0], [60.0, 0.0], [60.0, 14.0], [0.0, 14.0]]);
    let custom = RuleSet { preset: Some("generic_large_roof_access".into()), paths: Some(vec![PathRule { direction: PathDir::UpSlope, every_m: None, every_modules: Some(10), width_m: 1.2 }]), ..Default::default() };
    let s = field(&s, "bld-1/roof-0", Some(custom));
    let f = &s.fields[0];
    assert!(!f.modules.is_empty());
    let c = rules::check(&s, f).unwrap().unwrap();
    assert!(c.compliant, "{:?}", c.violations);
    // Perimeter setback 1.5 m everywhere on the flat roof.
    assert!(f.modules.iter().flat_map(|m| m.corners).all(|p| p[0] >= 1.5 - 1e-6 && p[0] <= 58.5 + 1e-6 && p[1] >= 1.5 - 1e-6 && p[1] <= 12.5 + 1e-6));
    // Ten modules between pathways: no run of more than 10 touching modules along a row.
    let mut row: Vec<f64> = f.modules.iter().filter(|m| m.row == 0).map(|m| m.corners[0][0]).collect();
    row.sort_by(f64::total_cmp);
    let mut run = 1; let mut longest = 1;
    for w in row.windows(2) { if w[1] - w[0] < 1.2 { run += 1; longest = longest.max(run); } else { run = 1; } }
    assert!(longest <= 10 && row.len() > 10, "{longest} of {}", row.len());
    assert!(rules::RuleSet { preset: Some("nope".into()), ..Default::default() }.resolve().is_err());
}
