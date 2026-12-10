use super::*;
use crate::mesh::dist;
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

fn roof_with_chimney(openings: Vec<Vec<[f64; 2]>>) -> Scene {
    apply(&Scene::new(Georef::default()), &[
        Edit::AddObject { id: None, name: "H".into(), layer: None, kind: Kind::Building { footprint: vec![[0.0, 0.0], [20.0, 0.0], [20.0, 10.0], [0.0, 10.0]], base_z: 0.0, eave_height: 6.0, roof: Roof::Flat, openings }, properties: Default::default(), source: None },
        // A long wall of roof equipment between the string and the inverter side (x = 10, y from 1 to 9).
        Edit::AddObject { id: None, name: "Duct".into(), layer: None, kind: Kind::Block { center: [10.0, 5.0], base_z: 6.0, length: 0.6, width: 8.0, height: 1.0, rotation_deg: 0.0 }, properties: Default::default(), source: None },
    ]).unwrap().0
}

#[test]
fn automatic_routing_goes_around_obstacles_and_down_to_the_inverter() {
    use crate::cables::FaceRouting;
    let s = roof_with_chimney(vec![]);
    let routing = |from: V3, to: V3| FaceRouting { face: "bld-1/roof-0".into(), from, to, clearance_m: 0.3, lift_m: 0.0, exit: None, avoid_modules: false };
    // Start west of the duct, inverter outside the east edge at ground level: the cable has to pass the duct's end.
    let r = routing([4.0, 5.0, 6.0], [21.0, 5.0, 1.5]);
    let path = r.path(&s).unwrap();
    assert!(path.len() >= 4, "{path:?}");
    assert_eq!(path[0], [4.0, 5.0, 6.0]);
    assert_eq!(*path.last().unwrap(), [21.0, 5.0, 1.5]);
    // It never crosses the duct (x 9.7-10.3, y 1-9) grown by the clearance, on the roof part of the path.
    let roof_part: Vec<_> = path.iter().filter(|p| p[2] >= 5.9).collect();
    for w in roof_part.windows(2) {
        for k in 0..=100 {
            let t = k as f64 / 100.0;
            let (x, y) = (w[0][0] + (w[1][0] - w[0][0]) * t, w[0][1] + (w[1][1] - w[0][1]) * t);
            assert!(!((9.4 + 1e-6..10.6 - 1e-6).contains(&x) && (0.7 + 1e-6..9.3 - 1e-6).contains(&y)), "{x} {y}");
        }
    }
    // Shortest: around the nearer end (the duct ends at y = 9 / y = 1; both are 4 m away from the centre line) -> detour via a corner.
    let direct = 17.0;
    let len: f64 = path.windows(2).map(|w| dist(w[0], w[1])).sum();
    assert!(len > direct + 1.5 && len < direct + 14.0, "{len}");
    // The exit leaves from the roof edge nearest the inverter and goes straight down.
    let exit = path[path.len() - 3];
    assert!((exit[0] - 20.0).abs() < 1e-6 && (exit[2] - 6.0).abs() < 1e-6, "{exit:?}");
    assert_eq!(path[path.len() - 2][2], 1.5);
    // Edit: creates a normal route that counts like any other.
    let (t, touched) = apply(&s, &[Edit::AutoRouteCable { route: route(CableKind::DcHomeRun, vec![]), routing: r.clone() }]).unwrap();
    assert_eq!(touched, vec!["cab-3"]);
    assert!((t.cables[0].length_m() - len).abs() < 1e-9);
    // Bigger clearance still finds the way (1.5 m would close the 10 m wide roof); a start inside the clearance zone and a blocked roof are errors.
    assert!(FaceRouting { clearance_m: 0.9, ..r.clone() }.path(&s).is_ok());
    assert!(routing([9.9, 5.0, 6.0], [21.0, 5.0, 1.5]).path(&s).is_err());
    assert!(routing([4.0, 5.0, 6.0], [21.0, 5.0, 1.5]).path(&roof_with_chimney(vec![])).is_ok());
    assert!(routing([40.0, 5.0, 6.0], [21.0, 5.0, 1.5]).path(&s).unwrap_err().contains("not on the roof"));
    // Without obstacles between, the roof part is a straight line.
    let clear = routing([4.0, 1.0, 6.0], [4.0, -1.0, 1.0]).path(&s).unwrap();
    assert_eq!(clear.len(), 4, "{clear:?}");
    // A wall of obstacles with no gap (its clearance zone closes the whole roof width): no route.
    let mut wall = s.clone();
    wall.objects.push(Object { id: "blk-9".into(), name: "Wall".into(), layer: "default".into(), kind: Kind::Block { center: [10.0, 5.0], base_z: 6.0, length: 0.6, width: 9.99, height: 1.0, rotation_deg: 0.0 }, hidden: false, properties: Default::default(), source: None });
    assert!(r.path(&wall).is_err(), "{:?}", r.path(&wall));
    // Modules can be avoided too.
    let mut with_modules = s.clone();
    with_modules.fields.push(place::ModuleField { id: "fld-7".into(), name: "F".into(), array_id: None, mount: place::Mount::Roof { face: "bld-1/roof-0".into(), standoff: 0.1 }, module: Default::default(), layout: Default::default(), modules: vec![], strings: vec![], inverter_at: None, source: None, module_seq: 0 });
    let with_modules = apply(&with_modules, &[Edit::AddModule { field: "fld-7".into(), at: [6.0, 5.0], portrait: None, rotate_deg: 0.0 }]).unwrap().0;
    let avoid = FaceRouting { avoid_modules: true, ..routing([4.0, 5.0, 6.0], [21.0, 5.0, 1.5]) }.path(&with_modules).unwrap();
    let plain = routing([4.0, 5.0, 6.0], [21.0, 5.0, 1.5]).path(&with_modules).unwrap();
    let l = |p: &Vec<V3>| p.windows(2).map(|w| dist(w[0], w[1])).sum::<f64>();
    assert!(l(&avoid) > l(&plain));
}
