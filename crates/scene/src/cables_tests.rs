use super::*;
use crate::cables::{AutoRoute, CableKind, CableRoute};

fn route(kind: CableKind, path: Vec<V3>) -> CableRoute {
    CableRoute { id: String::new(), name: "r".into(), kind, path, auto: None, string: None, unit: None, phases: 3, slack_m: 0.0, circuits: 1, width_m: None }
}

#[test]
fn lengths_follow_the_3d_path_and_feed_the_string_home_runs() {
    let s = apply(&Scene::new(Georef::default()), &[
        Edit::AddObject { id: None, name: "H".into(), layer: None, kind: Kind::Building { footprint: vec![[0.0, 0.0], [12.0, 0.0], [12.0, 8.0], [0.0, 8.0]], base_z: 0.0, eave_height: 6.0, roof: Roof::Gable { pitch_deg: 30.0 }, openings: vec![] }, properties: Default::default(), source: None },
        Edit::AddField { id: None, name: "F".into(), array_id: None, mount: place::Mount::Roof { face: "bld-1/roof-0".into(), standoff: 0.1 }, module: Default::default(), layout: Default::default(), source: None },
        Edit::PlaceModules { field: "fld-2".into() },
        Edit::RouteStrings { field: "fld-2".into(), modules_per_string: 6, inverter_at: Some([0.0, -1.0, 1.0]) },
    ]).unwrap().0;
    let straight = s.fields[0].strings[0].home_run_m;
    // Hand-measured: 3 m up, 4 m across, 3 m along, 3 m down = 13 m, plus 1 m slack.
    let mut home = route(CableKind::DcHomeRun, vec![[0.0, 0.0, 0.0], [0.0, 0.0, 3.0], [4.0, 0.0, 3.0], [4.0, 3.0, 3.0], [4.0, 3.0, 0.0]]);
    home.string = Some("fld-2/s0".into());
    home.slack_m = 1.0;
    let (t, touched) = apply(&s, &[Edit::AddCableRoute { route: home.clone() }]).unwrap();
    assert_eq!(touched, vec!["cab-3"]);
    assert_eq!(t.cables[0].length_m(), 14.0);
    assert_eq!(t.fields[0].strings[0].home_run_m, 28.0, "both conductors");
    assert_ne!(straight, 28.0);
    assert!(validate(&t).iter().all(|i| i.severity != "error"), "{:?}", validate(&t));
    // Re-routing the strings keeps the 3D length; removing the route does not restore it by itself.
    let (t2, _) = apply(&t, &[Edit::RouteStrings { field: "fld-2".into(), modules_per_string: 6, inverter_at: Some([0.0, -1.0, 1.0]) }]).unwrap();
    assert_eq!(t2.fields[0].strings[0].home_run_m, 28.0);
    // Auto route: up, x, y, down.
    let auto = AutoRoute { from: [0.0, 0.0, 0.0], to: [4.0, 3.0, 0.0], rise_m: 3.0 };
    let mut ac = route(CableKind::Ac, vec![]);
    ac.auto = Some(auto);
    let (t3, _) = apply(&t, &[Edit::AddCableRoute { route: ac }]).unwrap();
    assert_eq!(t3.cables[1].length_m(), 3.0 + 4.0 + 3.0 + 3.0);
    // A tray is a route that is not a circuit; bad edits are rejected.
    assert!(apply(&t, &[Edit::AddCableRoute { route: route(CableKind::Tray, vec![[0.0; 3]]) }]).is_err());
    assert_eq!(apply(&t, &[Edit::RemoveCableRoute { id: "nope".into() }]).unwrap_err().code, "NOT_FOUND");
    assert!(!serde_json::to_string(&s).unwrap().contains("cables"), "scenes without cables serialise as before");
}
