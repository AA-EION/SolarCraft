// SPDX-License-Identifier: GPL-3.0-or-later
//! 3D cable routes and trays (LAY-019): polylines in the scene for DC home runs,
//! DC mains, AC runs from an inverter to the grid connection point, and cable
//! trays. Lengths come from the 3D path (plus slack). A route linked to a string
//! sets that string's home-run length; the application imports the routes into
//! the cable plan (`source_route` = route id), which feeds cable losses and the
//! bill of materials.
use crate::mesh::dist;
use crate::{Scene, V3};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CableKind {
    /// String home run (both conductors follow the path): + and − from the string ends to the inverter.
    DcHomeRun,
    DcMain,
    /// Inverter AC output to the grid connection point.
    Ac,
    /// Cable tray or conduit carrying other routes; counted in metres, not as a circuit.
    Tray,
}

/// Rectilinear route generated between two points: up by `rise_m` above the higher end, across x then y, down.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct AutoRoute { pub from: V3, pub to: V3, #[serde(default)] pub rise_m: f64 }

impl AutoRoute {
    pub fn path(&self) -> Vec<V3> {
        let top = self.from[2].max(self.to[2]) + self.rise_m.max(0.0);
        let mut v = vec![self.from, [self.from[0], self.from[1], top], [self.to[0], self.from[1], top], [self.to[0], self.to[1], top], self.to];
        v.dedup_by(|a, b| dist(*a, *b) < 1e-9);
        v
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CableRoute {
    #[serde(default)]
    pub id: String,
    pub name: String,
    pub kind: CableKind,
    #[serde(default)]
    pub path: Vec<V3>,
    /// Fill `path` from this when the path is empty.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auto: Option<AutoRoute>,
    /// String route (`fld-4/s1`) a DC home run serves.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub string: Option<String>,
    /// Inverter unit (electrical design id) an AC run or DC main belongs to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unit: Option<String>,
    /// Phases of an AC run (1 or 3).
    #[serde(default = "three")]
    pub phases: u32,
    /// Extra length for terminations, risers into buildings and service loops, metres.
    #[serde(default)]
    pub slack_m: f64,
    /// Parallel identical runs this route stands for.
    #[serde(default = "one")]
    pub circuits: u32,
    /// Tray width, metres (trays only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub width_m: Option<f64>,
}

fn three() -> u32 { 3 }
fn one() -> u32 { 1 }

impl CableRoute {
    /// Length of the 3D polyline, metres.
    pub fn path_length_m(&self) -> f64 { self.path.windows(2).map(|w| dist(w[0], w[1])).sum() }
    /// Installed length of one run: path plus slack.
    pub fn length_m(&self) -> f64 { self.path_length_m() + self.slack_m }
}

impl Scene {
    pub fn cable(&self, id: &str) -> Option<&CableRoute> { self.cables.iter().find(|c| c.id == id) }

    /// Make linked string home runs agree with their 3D routes: both conductors, 2 × route length.
    pub(crate) fn sync_cable_links(&mut self) {
        let links: Vec<(String, f64)> = self.cables.iter().filter(|c| c.kind == CableKind::DcHomeRun).filter_map(|c| Some((c.string.clone()?, 2.0 * c.length_m()))).collect();
        for (sid, len) in links {
            if let Some(r) = self.fields.iter_mut().flat_map(|f| f.strings.iter_mut()).find(|r| r.id == sid) { r.home_run_m = len; }
        }
    }
}

pub(crate) fn validate(s: &Scene) -> Vec<crate::Issue> {
    let mut out = vec![];
    let mk = |sev: &str, id: &str, m: String| crate::Issue { severity: sev.into(), code: "SCENE_CABLE".into(), subject: id.into(), message: m };
    for c in &s.cables {
        if c.path.len() < 2 || c.path.iter().flatten().any(|v| !v.is_finite()) { out.push(mk("error", &c.id, format!("{}: a cable route needs at least two finite points", c.id))); continue; }
        if let Some(sid) = &c.string {
            if c.kind != CableKind::DcHomeRun { out.push(mk("warning", &c.id, format!("{}: only DC home runs link to strings", c.id))); }
            else if !s.fields.iter().flat_map(|f| &f.strings).any(|r| &r.id == sid) { out.push(mk("warning", &c.id, format!("{}: string {sid} does not exist (route strings first)", c.id))); }
        }
        if !matches!(c.phases, 1 | 3) || c.circuits == 0 || c.slack_m < 0.0 { out.push(mk("error", &c.id, format!("{}: phases must be 1 or 3, circuits at least 1, slack not negative", c.id))); }
    }
    out
}
