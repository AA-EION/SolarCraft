// SPDX-License-Identifier: GPL-3.0-or-later
//! Result XML saved by a PhotoPlan area (`Photoplan\<area>\<name>.xml`): planes, PV
//! polygons and placed module corners. The photo and the `.fpl` calibration stay opaque.
use super::document;
use roxmltree::Node;
use serde::{Deserialize, Serialize};

const MAX_PLANES: usize = 64;
const MAX_POLYGONS: usize = 256;
const MAX_OUTLINE_POINTS: usize = 1024;
const MAX_MODULES_PER_POLYGON: usize = 20_000;
const MAX_ABS_COORDINATE: f64 = 1.0e6;

#[derive(Debug, Clone, PartialEq, Default)]
pub(super) struct PhotoPlanResult { pub planes: Vec<Plane>, pub skipped: Vec<String> }

#[derive(Debug, Clone, PartialEq)]
pub(super) struct Plane { pub name: String, pub tilt_deg: f64, pub polygons: Vec<Polygon> }

#[derive(Debug, Clone, PartialEq)]
pub(super) struct Polygon { pub name: String, pub outline: Vec<[f64; 2]>, pub module_corners: Vec<[f64; 2]> }

/// What a user sees per module area in the import overview.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(super) struct PhotoPlanSummary {
    pub area: String,
    pub planes: usize,
    pub pv_polygons: usize,
    pub modules: u32,
    pub tilts_deg: Vec<f64>,
    pub pv_area_m2: f64,
    pub skipped: Vec<String>,
}

pub(super) fn parse(bytes: &[u8]) -> Result<PhotoPlanResult, String> {
    let doc = document(bytes, "PhotoPlan result").map_err(|error| error.message)?;
    let root = doc.root_element();
    if !root.has_tag_name("PROJECT") { return Err("The PhotoPlan result has no PROJECT root.".into()); }
    let mut result = PhotoPlanResult::default();
    for (index, node) in root.children().filter(|n| n.has_tag_name("Ebene")).enumerate() {
        let label = node.attribute("Bezeichnung").unwrap_or("").trim();
        let label = if label.is_empty() { format!("plane {}", index + 1) } else { label.to_owned() };
        if result.planes.len() + result.skipped.len() >= MAX_PLANES {
            result.skipped.push("Further PhotoPlan planes exceed the supported count.".into());
            break;
        }
        let Some(tilt) = node.attribute("Neigung").and_then(parse_degrees).filter(|t| (0.0..=90.0).contains(t)) else {
            result.skipped.push(format!("{label}: missing or invalid tilt."));
            continue;
        };
        let mut polygons = vec![];
        for (n, polygon) in node.children().filter(|n| n.has_tag_name("Polygon")).enumerate() {
            if n >= MAX_POLYGONS { result.skipped.push(format!("{label}: further polygons exceed the supported count.")); break; }
            if !polygon.attribute("Typ").is_some_and(|t| t.trim().eq_ignore_ascii_case("PV")) { continue; }
            match read_polygon(polygon) {
                Ok(p) => polygons.push(p),
                Err(reason) => result.skipped.push(format!("{label}, {}: {reason}", polygon.attribute("Bezeichnung").unwrap_or("polygon").trim())),
            }
        }
        result.planes.push(Plane { name: label, tilt_deg: tilt, polygons });
    }
    Ok(result)
}

fn parse_degrees(text: &str) -> Option<f64> {
    text.trim().trim_end_matches(['°', 'º']).trim().parse::<f64>().ok().filter(|v| v.is_finite())
}

fn read_polygon(node: Node<'_, '_>) -> Result<Polygon, String> {
    let outline = points(node.attribute("Koordinaten").ok_or("no outline")?, MAX_OUTLINE_POINTS)?;
    if outline.len() < 3 { return Err("outline has fewer than 3 points".into()); }
    let module_corners = match node.attribute("ModulKoordinaten") {
        Some(text) => points(text, MAX_MODULES_PER_POLYGON)?,
        None => vec![],
    };
    if let Some(text) = node.attribute("ModulMenge") {
        let declared: usize = text.trim().parse().map_err(|_| "invalid module count".to_owned())?;
        if declared != module_corners.len() {
            return Err(format!("module count {declared} does not match {} saved module positions", module_corners.len()));
        }
    }
    Ok(Polygon { name: node.attribute("Bezeichnung").unwrap_or("").trim().to_owned(), outline, module_corners })
}

fn points(text: &str, limit: usize) -> Result<Vec<[f64; 2]>, String> {
    let mut out = vec![];
    for pair in text.split(';').map(str::trim).filter(|p| !p.is_empty()) {
        if out.len() >= limit { return Err("too many coordinates".into()); }
        let mut parts = pair.split(',');
        let (Some(x), Some(y), None) = (parts.next(), parts.next(), parts.next()) else {
            return Err(format!("malformed coordinate pair '{pair}'"));
        };
        let number = |s: &str| s.trim().parse::<f64>().ok().filter(|v| v.is_finite() && v.abs() <= MAX_ABS_COORDINATE);
        let (Some(x), Some(y)) = (number(x), number(y)) else { return Err(format!("invalid number in '{pair}'")); };
        out.push([x, y]);
    }
    Ok(out)
}

pub(super) fn shoelace_area(outline: &[[f64; 2]]) -> f64 {
    let n = outline.len();
    (0..n).map(|i| { let (a, b) = (outline[i], outline[(i + 1) % n]); a[0] * b[1] - b[0] * a[1] }).sum::<f64>().abs() / 2.0
}

/// Combines the results of every XML file saved for one module area.
pub(super) fn summarize(area: &str, results: &[PhotoPlanResult]) -> PhotoPlanSummary {
    let planes: Vec<_> = results.iter().flat_map(|r| &r.planes).collect();
    let mut tilts: Vec<f64> = vec![];
    for plane in &planes {
        if !tilts.iter().any(|t| (t - plane.tilt_deg).abs() < 0.005) { tilts.push(plane.tilt_deg); }
    }
    PhotoPlanSummary {
        area: area.to_owned(),
        planes: planes.len(),
        pv_polygons: planes.iter().map(|p| p.polygons.len()).sum(),
        modules: planes.iter().flat_map(|p| &p.polygons).map(|p| p.module_corners.len() as u32).sum(),
        tilts_deg: tilts,
        pv_area_m2: planes.iter().flat_map(|p| &p.polygons).map(|p| shoelace_area(&p.outline)).sum(),
        skipped: results.iter().flat_map(|r| r.skipped.iter().cloned()).collect(),
    }
}

/// Warnings that compare the saved photo plan with the module area's own settings.
pub(super) fn cross_check(summary: &PhotoPlanSummary, declared_modules: Option<u32>, tilt_deg: Option<f64>) -> Vec<String> {
    let area = &summary.area;
    let mut warnings = vec![];
    for reason in &summary.skipped { warnings.push(format!("PhotoPlan result for {area}: skipped {reason}")); }
    if let Some(declared) = declared_modules.filter(|&d| d != summary.modules) {
        warnings.push(format!("PhotoPlan result for {area} places {} PV modules but the area declares {declared}.", summary.modules));
    }
    if let Some(tilt) = tilt_deg {
        if let Some(far) = summary.tilts_deg.iter().find(|t| (*t - tilt).abs() > 1.0) {
            warnings.push(format!("PhotoPlan plane tilt {far:.1} deg differs from the module tilt {tilt:.1} deg of {area}."));
        }
    }
    warnings
}

#[cfg(test)]
mod tests {
    use super::*;

    const BASIC: &str = "\u{feff}<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<PROJECT Bezeichnung=\"T\" >\n\
<Ebene Bezeichnung=\"E1\"  Neigung=\"27.61°\" >\n\
<Polygon Bezeichnung=\"A\"  Typ=\"PV\"  ModulID=\"5\"  ModulMenge=\"2\"  ModulKoordinaten=\"0,0;1,0;\"  Koordinaten=\"0,0;4,0;4,3;0,3;\" >\n</Polygon>\n\
<Polygon Bezeichnung=\"B\"  Typ=\"PV\"  ModulMenge=\"1\"  ModulKoordinaten=\"0.5,0.5;\"  Koordinaten=\"0,0;2,0;2,2;\" >\n</Polygon>\n\
<Polygon Bezeichnung=\"Hindernis\"  Typ=\"Dachfenster\"  Koordinaten=\"0,0;1,0;1,1;\" >\n</Polygon>\n</Ebene>\n\
<Ebene Bezeichnung=\"E2\"  Neigung=\"30°\" >\n\
<Polygon Typ=\"PV\" ModulMenge=\"1\" ModulKoordinaten=\"1,1;\" Koordinaten=\"0,0;1,0;1,1;0,1;\"></Polygon>\n</Ebene>\n</PROJECT>";

    #[test]
    fn parses_planes_polygons_skips_non_pv_and_strips_bom() {
        let result = parse(BASIC.as_bytes()).unwrap();
        assert_eq!(result.planes.len(), 2);
        assert_eq!(result.planes[0].polygons.len(), 2);
        assert!((result.planes[0].tilt_deg - 27.61).abs() < 1e-9);
        assert_eq!(result.planes[0].polygons[0].module_corners, vec![[0.0, 0.0], [1.0, 0.0]]);
        assert!(result.skipped.is_empty());
        let summary = summarize("Area 1", &[result]);
        assert_eq!((summary.planes, summary.pv_polygons, summary.modules), (2, 3, 4));
        assert!((summary.pv_area_m2 - (12.0 + 2.0 + 1.0)).abs() < 1e-9);
        assert_eq!(summary.tilts_deg, vec![27.61, 30.0]);
    }

    #[test]
    fn rejects_invalid_numbers_short_outlines_and_count_mismatch() {
        let xml = "<PROJECT><Ebene Neigung=\"10°\">\
<Polygon Bezeichnung=\"nan\" Typ=\"PV\" Koordinaten=\"0,0;1,NaN;1,1;\"/>\
<Polygon Bezeichnung=\"two\" Typ=\"PV\" Koordinaten=\"0,0;1,1;\"/>\
<Polygon Bezeichnung=\"count\" Typ=\"PV\" ModulMenge=\"3\" ModulKoordinaten=\"0,0;1,1;\" Koordinaten=\"0,0;1,0;1,1;\"/>\
<Polygon Bezeichnung=\"huge\" Typ=\"PV\" Koordinaten=\"0,0;1e12,0;1,1;\"/>\
</Ebene><Ebene Neigung=\"abc\"/></PROJECT>";
        let result = parse(xml.as_bytes()).unwrap();
        assert!(result.planes[0].polygons.is_empty());
        assert_eq!(result.planes.len(), 1);
        assert_eq!(result.skipped.len(), 5);
        assert!(result.skipped.iter().any(|s| s.contains("module count 3 does not match 2")));
        assert!(result.skipped.iter().any(|s| s.contains("invalid number")));
        assert!(parse(b"<Other/>").is_err());
        assert!(parse(b"not xml").is_err());
    }

    #[test]
    fn cross_checks_report_module_count_tilt_and_skips() {
        let summary = summarize("Roof", &[parse(BASIC.as_bytes()).unwrap()]);
        let warnings = cross_check(&summary, Some(10), Some(20.0));
        assert!(warnings.iter().any(|w| w.contains("places 4 PV modules but the area declares 10")));
        assert!(warnings.iter().any(|w| w.contains("27.6 deg differs from the module tilt 20.0")));
        assert!(cross_check(&summary, Some(4), Some(27.0)).iter().any(|w| w.contains("30.0 deg")));
        let ok = summarize("Roof", &[parse(b"<PROJECT><Ebene Neigung=\"20.5\xC2\xB0\"/></PROJECT>").unwrap()]);
        assert!(cross_check(&PhotoPlanSummary { modules: 0, ..ok }, Some(0), Some(20.0)).is_empty());
    }
}
