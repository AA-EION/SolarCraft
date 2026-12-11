// SPDX-License-Identifier: GPL-3.0-or-later
//! Category records pinned into the project (CAT-013): trackers, mounting systems, protection
//! devices (fuses, circuit breakers, surge protective devices), cables and thermal equipment.
//!
//! A pinned record is an embedded copy of the user-library record with its provenance (library
//! tag, revision, time), like modules and inverters, so a project stays portable. The simulation
//! never reads these records; they feed:
//!
//! * the bill of materials (`bom.rs`): pinned mounting systems, cables and protection devices
//!   name the part instead of the generic text when they fit the design (see the `pinned_*`
//!   matchers below),
//! * validation (`validate.rs`): a pinned fuse, breaker or SPD is checked against the duty the
//!   protection rules compute for the design (`check_protection`),
//! * tracker settings: the app copies a pinned tracker's geometry into an array's tracker
//!   configuration (`category_apply_tracker`); the resulting tracker settings are ordinary project
//!   data.
//!
//! Without pinned records nothing changes: the field is omitted from the project file.
use crate::cable::{Circuit, Kind};
use crate::devices::{Device, DeviceKind};
use crate::Project;
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const KINDS: [&str; 10] = ["tracker", "mounting_system", "fuse", "circuit_breaker", "spd", "cable", "heat_pump", "boiler", "hot_water_tank", "ev_vehicle"];

/// Where the pinned copy came from.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct PinSource {
    /// Library the record was read from (`local`, `shared`, `folder:<name>`).
    #[serde(default)]
    pub library: String,
    /// Library revision at pin time.
    #[serde(default)]
    pub rev: i64,
    #[serde(default)]
    pub updated_unix: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PinnedRecord {
    pub kind: String,
    pub id: String,
    /// The canonical record as pinned.
    pub record: Value,
    #[serde(default)]
    pub source: PinSource,
    /// JSON pointers of project settings filled from this record (`/arrays/0/tracking`,
    /// `/fleet/groups/1`), set by the app when it applies the record.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub used_by: Vec<String>,
}

impl PinnedRecord {
    pub fn text(&self, key: &str) -> &str { self.record.get(key).and_then(Value::as_str).unwrap_or("") }
    pub fn num(&self, key: &str) -> Option<f64> { self.record.get(key).and_then(Value::as_f64) }
    pub fn manufacturer(&self) -> &str { self.text("manufacturer") }
    pub fn model(&self) -> &str { self.text("model") }
}

pub fn valid(r: &PinnedRecord) -> bool {
    KINDS.contains(&r.kind.as_str()) && !r.id.trim().is_empty() && r.record.is_object() && r.record.get("id").and_then(Value::as_str) == Some(r.id.as_str())
}

pub fn of_kind<'a>(p: &'a Project, kind: &'a str) -> impl Iterator<Item = &'a PinnedRecord> {
    p.library.pinned_categories.iter().filter(move |r| r.kind == kind)
}

/// Mount types of the pinned mounting systems that suit a scene mount (`roof`, `roof_rack`, `ground`).
fn mount_types(mount: &str) -> &'static [&'static str] {
    match mount {
        "roof" => &["pitched_roof"],
        "roof_rack" => &["flat_roof_ballasted", "flat_roof_tilted"],
        _ => &["ground_fixed", "pole", "carport"],
    }
}

/// First pinned mounting system that suits the scene mount (`roof`, `roof_rack`, `ground`).
pub fn pinned_mounting<'a>(p: &'a Project, mount: &str) -> Option<&'a PinnedRecord> {
    let ok = mount_types(mount);
    of_kind(p, "mounting_system").find(|r| ok.contains(&r.text("mount_type")))
}

/// First pinned cable of the same use and conductor with this cross-section.
pub fn pinned_cable<'a>(p: &'a Project, c: &Circuit) -> Option<&'a PinnedRecord> {
    let uses: &[&str] = match c.kind { Kind::DcString => &["dc_string"], Kind::DcMain => &["dc_main"], Kind::AcSingle | Kind::AcThree => &["ac"] };
    let conductor = match c.metal { crate::cable::Metal::Copper => "copper", crate::cable::Metal::Aluminium => "aluminium" };
    of_kind(p, "cable").find(|r| {
        (r.text("use").is_empty() || uses.contains(&r.text("use"))) && r.text("conductor") == conductor
            && r.num("cross_section_mm2").is_some_and(|a| (a - c.area_mm2).abs() < 1e-6)
    })
}

/// Whether a pinned protection record satisfies the duty the rules computed for `d`
/// (current within the derived window or at least the minimum, voltage at least the minimum).
pub fn satisfies(r: &PinnedRecord, d: &Device) -> bool {
    let dc = matches!(d.kind, DeviceKind::StringFuse | DeviceKind::DcIsolator | DeviceKind::SpdDc);
    let current_ok = |rated: f64| d.min_a.is_none_or(|m| rated + 1e-9 >= m) && d.max_a.is_none_or(|m| rated <= m + 1e-9);
    let voltage_ok = |rated: f64| d.min_v.is_none_or(|m| rated + 1e-9 >= m);
    let type_ok = |t: &str| t.is_empty() || (t == "dc") == dc;
    match (r.kind.as_str(), d.kind) {
        ("fuse", DeviceKind::StringFuse) => r.num("rated_current_a").is_some_and(current_ok) && r.num("rated_voltage_v").is_some_and(voltage_ok) && type_ok(r.text("current_type")),
        ("circuit_breaker", DeviceKind::AcBreaker) => r.num("rated_current_a").is_some_and(|a| d.min_a.is_none_or(|m| a + 1e-9 >= m))
            && type_ok(r.text("current_type")) && d.poles.is_none_or(|n| r.num("poles").is_some_and(|x| x >= f64::from(n))),
        ("spd", DeviceKind::SpdDc | DeviceKind::SpdAc) => r.num("uc_v").is_some_and(voltage_ok) && r.text("current_type") == if dc { "dc" } else { "ac" },
        _ => false,
    }
}

/// The pinned record that names `d` in the BOM: the first satisfying one of the matching kind.
pub fn pinned_protection<'a>(p: &'a Project, d: &Device) -> Option<&'a PinnedRecord> {
    let kind = match d.kind { DeviceKind::StringFuse => "fuse", DeviceKind::AcBreaker => "circuit_breaker", DeviceKind::SpdDc | DeviceKind::SpdAc => "spd", _ => return None };
    of_kind(p, kind).find(|r| satisfies(r, d))
}

/// One finding of the protection check.
#[derive(Debug, Clone, PartialEq)]
pub struct Finding { pub code: &'static str, pub pointer: String, pub message: String }

/// Compare pinned fuses, circuit breakers and SPDs with the computed duty. A kind with pinned
/// records is checked against every device of that kind: when none of the pinned records satisfies a
/// device the finding says which bound is missed. Empty when nothing is pinned.
pub fn check_protection(p: &Project) -> Vec<Finding> {
    let pinned: Vec<(usize, &PinnedRecord)> = p.library.pinned_categories.iter().enumerate().filter(|(_, r)| matches!(r.kind.as_str(), "fuse" | "circuit_breaker" | "spd")).collect();
    if pinned.is_empty() { return vec![]; }
    let mut out = vec![];
    for d in crate::devices::select(p) {
        let kind = match d.kind { DeviceKind::StringFuse => "fuse", DeviceKind::AcBreaker => "circuit_breaker", DeviceKind::SpdDc | DeviceKind::SpdAc => "spd", _ => continue };
        let candidates: Vec<&(usize, &PinnedRecord)> = pinned.iter().filter(|(_, r)| r.kind == kind).collect();
        if candidates.is_empty() || candidates.iter().any(|(_, r)| satisfies(r, &d)) { continue; }
        let (index, r) = *candidates[0];
        let need = match (d.min_a, d.max_a, d.min_v) {
            (Some(a), Some(b), Some(v)) => format!("{a:.1} to {b:.1} A and at least {v:.0} V"),
            (Some(a), None, Some(v)) => format!("at least {a:.1} A and {v:.0} V"),
            (Some(a), None, None) => format!("at least {a:.1} A"),
            (None, None, Some(v)) => format!("at least {v:.0} V"),
            _ => "the computed duty".into(),
        };
        let (code, label) = match kind { "fuse" => ("PINNED_FUSE_RATING", "fuse"), "circuit_breaker" => ("PINNED_BREAKER_RATING", "circuit breaker"), _ => ("PINNED_SPD_RATING", "surge protective device") };
        out.push(Finding { code, pointer: format!("/library/pinned_categories/{index}"), message: format!("Pinned {label} {} {} does not meet the duty of '{}' ({need}).", r.manufacturer(), r.model(), d.unit_name) });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn rec(kind: &str, id: &str, body: Value) -> PinnedRecord {
        let mut record = body;
        record["id"] = json!(id);
        record["manufacturer"] = json!("Acme");
        record["model"] = json!(id);
        PinnedRecord { kind: kind.into(), id: id.into(), record, source: PinSource::default(), used_by: vec![] }
    }

    #[test]
    fn unpinned_project_has_no_findings_and_omits_the_field() {
        let p = Project::new("p", "p", 48.0, 11.0);
        assert!(check_protection(&p).is_empty());
        assert!(serde_json::to_value(&p.library).unwrap().get("pinned_categories").is_none());
    }

    #[test]
    fn undersized_pinned_breaker_is_flagged_and_adequate_one_is_used() {
        let mut p = Project::new("p", "p", 48.0, 11.0);
        p.set_by_pointer("/arrays/0/target_kwp", json!(8.0)).unwrap();
        p.library.pinned_categories.push(rec("circuit_breaker", "cb-tiny", json!({"rated_current_a": 2, "rated_voltage_v": 400, "poles": 4})));
        let f = check_protection(&p);
        assert!(f.iter().any(|x| x.code == "PINNED_BREAKER_RATING"), "{f:?}");
        p.library.pinned_categories.push(rec("circuit_breaker", "cb-big", json!({"rated_current_a": 125, "rated_voltage_v": 400, "poles": 4})));
        assert!(check_protection(&p).is_empty());
        let breaker = crate::devices::select(&p).into_iter().find(|d| d.kind == DeviceKind::AcBreaker).unwrap();
        assert_eq!(pinned_protection(&p, &breaker).unwrap().id, "cb-big");
    }

    #[test]
    fn mounting_and_cable_matchers() {
        let mut p = Project::new("p", "p", 48.0, 11.0);
        p.library.pinned_categories.push(rec("mounting_system", "m1", json!({"mount_type": "pitched_roof"})));
        assert!(pinned_mounting(&p, "roof").is_some() && pinned_mounting(&p, "ground").is_none());
        p.library.pinned_categories.push(rec("cable", "c6", json!({"conductor": "copper", "cross_section_mm2": 6.0, "use": "dc_string"})));
        let row = |kind: &str, area: f64| -> Circuit { serde_json::from_value(json!({"label": "a", "kind": kind, "metal": "copper", "length_m": 20, "area_mm2": area, "temperature_c": 30,
            "voltage_v": 400, "current_a": 10, "circuits": 1, "target_drop_pct": 2})).unwrap() };
        assert!(pinned_cable(&p, &row("dc_string", 6.0)).is_some());
        assert!(pinned_cable(&p, &row("dc_string", 10.0)).is_none() && pinned_cable(&p, &row("ac_three", 6.0)).is_none());
    }
}
