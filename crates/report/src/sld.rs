// SPDX-License-Identifier: GPL-3.0-or-later
//! Single-line diagram, protection and conductor schematic and dimensioned sheet pages of the
//! Planner report (ELEC-009, RPT-013). All symbols are plain geometric shapes drawn here
//! (rectangles, circles, lines) in the general single-line style; none is copied from a
//! standard's drawings or a vendor tool.
use crate::i18n::Lang;
use crate::profiles::ContentSection;
use crate::{tr, units, ReportInput, View};
use solarcraft_model::single_line::{NodeKind, SingleLine};
use std::fmt::Write;

const FONT_CSS: &str = "'Source Sans 3', sans-serif";
const INK: &str = "#1f2937";
const MUTED: &str = "#6b7280";
const DC: &str = "#b45309";
const AC: &str = "#1d4ed8";

fn esc(s: &str) -> String { s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;") }

/// Word wrap into at most `lines` lines of about `width` characters (the rest is cut with an ellipsis).
fn wrap(text: &str, width: usize, lines: usize) -> Vec<String> {
    let mut out: Vec<String> = vec![];
    for word in text.split_whitespace() {
        match out.last_mut() {
            Some(l) if l.chars().count() + 1 + word.chars().count() <= width => { l.push(' '); l.push_str(word); }
            _ => out.push(word.to_string()),
        }
    }
    if out.len() > lines {
        out.truncate(lines);
        if let Some(l) = out.last_mut() { *l = format!("{}…", l.chars().take(width.saturating_sub(1)).collect::<String>()); }
    }
    out
}

/// Standard name of a symbol in the report language.
pub fn kind_name(k: NodeKind, l: Lang) -> String {
    match k {
        NodeKind::PvArray => tr(l, "PV array", "Generador FV", "PV-Generator", "Gerador FV"),
        NodeKind::Combiner => tr(l, "String combiner", "Caja de strings", "Stringsammler", "Caixa de strings"),
        NodeKind::Inverter => tr(l, "Inverter", "Inversor", "Wechselrichter", "Inversor"),
        NodeKind::Fuse => tr(l, "String fuse", "Fusible de cadena", "String-Sicherung", "Fusível de string"),
        NodeKind::DcIsolator => tr(l, "DC isolator", "Seccionador CC", "DC-Trennschalter", "Seccionador CC"),
        NodeKind::SpdDc => tr(l, "DC surge protection", "Protección contra sobretensiones CC", "DC-Überspannungsschutz", "Proteção contra surtos CC"),
        NodeKind::Breaker => tr(l, "AC breaker", "Interruptor automático CA", "AC-Leitungsschutzschalter", "Disjuntor CA"),
        NodeKind::Rcd => tr(l, "Residual-current device", "Interruptor diferencial", "Fehlerstromschutzschalter", "Dispositivo DR"),
        NodeKind::SpdAc => tr(l, "AC surge protection", "Protección contra sobretensiones CA", "AC-Überspannungsschutz", "Proteção contra surtos CA"),
        NodeKind::Meter => tr(l, "Meter", "Contador", "Zähler", "Medidor"),
        NodeKind::Transformer => tr(l, "Transformer", "Transformador", "Transformator", "Transformador"),
        NodeKind::GridPoint => tr(l, "Grid connection point", "Punto de conexión a la red", "Netzanschlusspunkt", "Ponto de conexão à rede"),
        NodeKind::Battery => tr(l, "Battery", "Batería", "Batterie", "Bateria"),
    }
}

/// Geometric symbol centred on (0, 0) inside a 44 × 44 box with terminals at (±22, 0).
fn symbol(k: NodeKind, color: &str) -> String {
    let s = format!(r#"stroke="{INK}" stroke-width="1.8" stroke-linecap="round""#);
    let _ = color;
    match k {
        NodeKind::PvArray => format!(r##"<rect x="-20" y="-16" width="40" height="32" fill="#fff7ed" {s}/><path d="M-20 16L20 -16M-7 -6L-1 -12M3 2L9 -4M-12 6L-6 0" {s} fill="none"/>"##),
        NodeKind::Combiner => format!(r#"<rect x="-18" y="-16" width="36" height="32" {s} fill="none"/><path d="M-18 -8h14M-18 0h14M-18 8h14M-4 -8v16M-4 0h22" {s} fill="none"/><circle cx="-4" cy="0" r="2" fill="{INK}"/>"#),
        NodeKind::Inverter => format!(r##"<rect x="-20" y="-20" width="40" height="40" fill="#eff6ff" {s}/><path d="M-20 20L20 -20M-14 -12h8M-14 -8h8M4 8q3 -5 6 0t6 0" {s} fill="none"/>"##),
        NodeKind::Fuse => format!(r#"<path d="M-22 0h6M16 0h6" {s} fill="none"/><rect x="-16" y="-6" width="32" height="12" {s} fill="none"/><path d="M-16 0h32" {s} fill="none"/>"#),
        NodeKind::DcIsolator => format!(r#"<path d="M-22 0h10M12 0h10M-12 0L8 -14M2 -6l5 -5" {s} fill="none"/><circle cx="-12" cy="0" r="2" fill="{INK}"/><circle cx="12" cy="0" r="2" fill="{INK}"/>"#),
        NodeKind::Breaker => format!(r#"<path d="M-22 0h10M12 0h10M-12 0L8 -14M3 -17l10 6M13 -17l-10 6" {s} fill="none"/><circle cx="-12" cy="0" r="2" fill="{INK}"/><circle cx="12" cy="0" r="2" fill="{INK}"/>"#),
        NodeKind::Rcd => format!(r#"<path d="M-22 0h10M12 0h10M-12 0L8 -14" {s} fill="none"/><circle cx="-12" cy="0" r="2" fill="{INK}"/><circle cx="12" cy="0" r="2" fill="{INK}"/><ellipse cx="0" cy="8" rx="8" ry="5" {s} fill="none"/>"#),
        NodeKind::SpdDc | NodeKind::SpdAc => format!(r#"<path d="M-22 0h44M0 0v6" {s} fill="none"/><rect x="-6" y="6" width="12" height="16" {s} fill="none"/><path d="M0 22v6M-8 28h16M-5 31h10M-2 34h4" {s} fill="none"/>"#),
        NodeKind::Meter => format!(r##"<path d="M-22 0h6M16 0h6" {s} fill="none"/><circle cx="0" cy="0" r="16" fill="#f8fafc" {s}/><text x="0" y="4" font-size="10" text-anchor="middle" fill="{INK}" stroke="none">kWh</text>"##),
        NodeKind::Transformer => format!(r#"<path d="M-22 0h5M17 0h5" {s} fill="none"/><circle cx="-6" cy="0" r="11" {s} fill="none"/><circle cx="6" cy="0" r="11" {s} fill="none"/>"#),
        NodeKind::GridPoint => format!(r#"<path d="M-22 0h18" {s} fill="none"/><path d="M-4 -18v36" stroke="{INK}" stroke-width="5" fill="none"/><path d="M0 -12l12 -6M0 0h14M0 12l12 6" {s} fill="none"/>"#),
        NodeKind::Battery => format!(r#"<path d="M-22 0h11M11 0h11M-11 -12v24M-4 -6v12M3 -12v24M10 -6v12" {s} fill="none"/><path d="M-18 -8h5M-15.5 -10.5v5" {s} fill="none"/>"#),
    }
}

/// The single-line diagram as an SVG figure.
pub fn single_line_svg(sl: &SingleLine, l: Lang) -> String {
    let (lo, hi) = sl.bounds();
    let (x0, y0) = (lo[0] - 70.0, lo[1] - 60.0);
    let (w, h) = (hi[0] - lo[0] + 140.0, hi[1] - lo[1] + 190.0);
    let mut svg = format!(r##"<svg xmlns="http://www.w3.org/2000/svg" width="{w:.0}" height="{h:.0}" viewBox="{x0:.0} {y0:.0} {w:.0} {h:.0}" font-family="{FONT_CSS}"><rect x="{x0:.0}" y="{y0:.0}" width="{w:.0}" height="{h:.0}" fill="#ffffff"/>"##);
    let at = |id: &str| sl.nodes.iter().find(|n| n.id == id);
    for e in &sl.edges {
        let (Some(a), Some(b)) = (at(&e.from), at(&e.to)) else { continue };
        let color = if e.dc { DC } else { AC };
        let (xa, xb) = (a.x + 22.0, b.x - 22.0);
        let xm = (xa + xb) / 2.0;
        let d = if (a.y - b.y).abs() < 0.5 { format!("M{xa:.1} {:.1}H{xb:.1}", a.y) } else { format!("M{xa:.1} {:.1}H{xm:.1}V{:.1}H{xb:.1}", a.y, b.y) };
        let _ = write!(svg, r#"<path d="{d}" stroke="{color}" stroke-width="2" fill="none"/>"#);
        if !e.label.is_empty() {
            let (tx, ty) = if (a.y - b.y).abs() < 0.5 { ((xa + xb) / 2.0, a.y - 8.0) } else { (xm, a.y.min(b.y) - 8.0) };
            let lines = wrap(&e.label, 16, 3);
            let ty = ty - 12.0 * (lines.len().saturating_sub(1)) as f64;
            for (i, line) in lines.iter().enumerate() {
                let _ = write!(svg, r#"<text x="{tx:.1}" y="{:.1}" font-size="11" text-anchor="middle" fill="{color}">{}</text>"#, ty + 12.0 * i as f64, esc(line));
            }
        }
    }
    for n in &sl.nodes {
        let color = if n.kind.is_dc() { DC } else { AC };
        let _ = write!(svg, r#"<g transform="translate({:.1} {:.1})">{}</g>"#, n.x, n.y, symbol(n.kind, color));
        let name = if n.label.is_empty() { kind_name(n.kind, l) } else { n.label.clone() };
        let mut y = n.y + 40.0;
        for line in wrap(&name, 20, 2) {
            let _ = write!(svg, r#"<text x="{:.1}" y="{y:.1}" font-size="13" font-weight="bold" text-anchor="middle" fill="{INK}">{}</text>"#, n.x, esc(&line));
            y += 14.0;
        }
        if !n.label.is_empty() && !n.detail.is_empty() || n.label.is_empty() && !n.detail.is_empty() {
            for line in wrap(&n.detail, 22, 3) {
                let _ = write!(svg, r#"<text x="{:.1}" y="{y:.1}" font-size="11.5" text-anchor="middle" fill="{MUTED}">{}</text>"#, n.x, esc(&line));
                y += 13.0;
            }
        }
    }
    let ly = y0 + h - 14.0;
    let _ = write!(svg, r#"<path d="M{:.0} {ly:.0}h28" stroke="{DC}" stroke-width="2"/><text x="{:.0}" y="{:.0}" font-size="12" fill="{INK}">DC</text><path d="M{:.0} {ly:.0}h28" stroke="{AC}" stroke-width="2"/><text x="{:.0}" y="{:.0}" font-size="12" fill="{INK}">AC</text>"#,
        x0 + 12.0, x0 + 46.0, ly + 4.0, x0 + 86.0, x0 + 120.0, ly + 4.0);
    svg.push_str("</svg>");
    svg
}

struct Row {
    label: String,
    dc: bool,
    area: String,
    metal: &'static str,
    length: f64,
    device: Option<f64>,
    current: f64,
    ampacity: Option<f64>,
    drop_pct: f64,
    target_pct: f64,
    circuits: u32,
    ok: bool,
}

fn rows(input: &ReportInput) -> Vec<Row> {
    let p = input.project;
    let us = units::of(p);
    let l = input.lang;
    let electrical = solarcraft_model::derive::electrical(p);
    p.cable_plan.iter().filter_map(|spec| {
        let c = solarcraft_model::cable::resolve(p, &electrical, spec).ok()?;
        let e = c.estimate().ok()?;
        let ok = e.drop_ok && e.ampacity_ok != Some(false) && e.protection_ok != Some(false);
        Some(Row { label: c.label.clone(), dc: c.is_dc(), area: units::cable_section(l, us, c.area_mm2, 1), metal: if c.metal == solarcraft_model::cable::Metal::Copper { "Cu" } else { "Al" },
            length: c.length_m + c.extra_m, device: c.protection_a, current: c.design_current_a.unwrap_or(c.current_a), ampacity: e.allowed_a, drop_pct: e.drop_pct, target_pct: c.target_drop_pct, circuits: c.circuits, ok })
    }).collect()
}

/// One schematic per chunk of circuits: source, protective device, conductor and load for each circuit,
/// with rating, cross-section, length and voltage drop printed on it.
fn schematic_svg(rows: &[Row], l: Lang, us: solarcraft_model::report::UnitSystem) -> String {
    let row_h = 78.0;
    let h = rows.len() as f64 * row_h + 34.0;
    let n = |v: f64, d: usize| l.num(v, d);
    let mut svg = format!(r##"<svg xmlns="http://www.w3.org/2000/svg" width="900" height="{h:.0}" viewBox="0 0 900 {h:.0}" font-family="{FONT_CSS}"><rect width="900" height="{h:.0}" fill="#ffffff"/>"##);
    for (i, r) in rows.iter().enumerate() {
        let y = 36.0 + i as f64 * row_h;
        let color = if r.dc { DC } else { AC };
        let src = if r.dc { tr(l, "PV source", "Fuente FV", "PV-Quelle", "Fonte FV") } else { tr(l, "Inverter", "Inversor", "Wechselrichter", "Inversor") };
        let dst = if r.dc { tr(l, "Inverter", "Inversor", "Wechselrichter", "Inversor") } else { tr(l, "AC distribution", "Distribución CA", "AC-Verteilung", "Distribuição CA") };
        let _ = write!(svg, r##"<rect x="14" y="{:.0}" width="104" height="36" rx="5" fill="#f1f5f9" stroke="{INK}"/><text x="66" y="{:.0}" font-size="12" text-anchor="middle" fill="{INK}">{}</text>"##, y - 18.0, y + 4.0, esc(&wrap(&src, 16, 1).join(" ")));
        let _ = write!(svg, r#"<path d="M118 {y:.0}H150M194 {y:.0}H600" stroke="{color}" stroke-width="2.5" fill="none"/>"#);
        let kind = if r.dc && r.device.is_some() { NodeKind::Fuse } else { NodeKind::Breaker };
        let _ = write!(svg, r#"<g transform="translate(172 {y:.0})">{}</g>"#, symbol(kind, color));
        let device = r.device.map_or("–".to_string(), |a| format!("{} A", n(a, 0)));
        let _ = write!(svg, r#"<text x="172" y="{:.0}" font-size="12" font-weight="bold" text-anchor="middle" fill="{INK}">{}</text>"#, y + 30.0, esc(&device));
        let _ = write!(svg, r#"<text x="400" y="{:.0}" font-size="12.5" text-anchor="middle" fill="{color}">{} {} · {} {}</text>"#, y - 8.0, esc(&r.area), r.metal, n(units::length(us, r.length), 1), units::length_unit(us));
        let times = if r.circuits > 1 { format!("{} × ", r.circuits) } else { String::new() };
        let _ = write!(svg, r#"<text x="400" y="{:.0}" font-size="11.5" text-anchor="middle" fill="{MUTED}">{times}{} A · ΔV {} % / {} %</text>"#, y + 16.0, n(r.current, 1), n(r.drop_pct, 2), n(r.target_pct, 1));
        let _ = write!(svg, r##"<rect x="600" y="{:.0}" width="104" height="36" rx="5" fill="#f1f5f9" stroke="{INK}"/><text x="652" y="{:.0}" font-size="12" text-anchor="middle" fill="{INK}">{}</text>"##, y - 18.0, y + 4.0, esc(&wrap(&dst, 16, 1).join(" ")));
        let _ = write!(svg, r#"<text x="720" y="{:.0}" font-size="12.5" font-weight="bold" fill="{INK}">{}</text>"#, y - 4.0, esc(&r.label.chars().take(34).collect::<String>()));
        let amp = r.ampacity.map_or(String::new(), |a| format!("{} {} A", tr(l, "Ampacity", "Ampacidad", "Strombelastbarkeit", "Capacidade de corrente"), n(a, 1)));
        let _ = write!(svg, r#"<text x="720" y="{:.0}" font-size="11.5" fill="{MUTED}">{}</text>"#, y + 12.0, esc(&amp));
        let _ = write!(svg, r##"<circle cx="880" cy="{y:.0}" r="6" fill="{}"/>"##, if r.ok { "#15803d" } else { "#b91c1c" });
    }
    svg.push_str("</svg>");
    svg
}

/// Pages added to the Planner report when the project has the data for them: the single-line
/// diagram (a saved one, or the plant's with a cable plan), the protection and conductor
/// schematics, and the dimensioned DXF sheet of a scene.
pub(crate) fn planner_pages(view: &mut View, input: &ReportInput) {
    let l = input.lang;
    let p = input.project;
    let us = units::of(p);
    if p.single_line.is_some() || !p.cable_plan.is_empty() {
        let sl = solarcraft_model::single_line::effective(p);
        if !sl.is_empty() {
            let mut sec = ContentSection::new("single_line", tr(l, "Single-line diagram", "Diagrama unifilar", "Einpoliges Schaltbild", "Diagrama unifilar"));
            sec.figure(single_line_svg(&sl, l), "", view);
            view.contents.push(sec);
        }
    }
    let rs = rows(input);
    if !rs.is_empty() {
        let n = |v: f64, d: usize| l.num(v, d);
        let mut sec = ContentSection::new("protection_schematic", tr(l, "Protection and conductor schematic", "Esquema de protecciones y conductores", "Schutz- und Leitungsschaltplan", "Esquema de proteções e condutores"));
        for chunk in rs.chunks(8) { sec.figure(schematic_svg(chunk, l, us), "", view); }
        sec.table(vec![
            tr(l, "Circuit", "Circuito", "Stromkreis", "Circuito"),
            tr(l, "Device (A)", "Dispositivo (A)", "Schutzorgan (A)", "Dispositivo (A)"),
            units::cable_section_unit(us).into(),
            format!("{} ({})", tr(l, "Length", "Longitud", "Länge", "Comprimento"), units::length_unit(us)),
            tr(l, "Design current (A)", "Corriente de proyecto (A)", "Bemessungsstrom (A)", "Corrente de projeto (A)"),
            tr(l, "Ampacity (A)", "Ampacidad (A)", "Strombelastbarkeit (A)", "Capacidade de corrente (A)"),
            tr(l, "Voltage drop (%)", "Caída de tensión (%)", "Spannungsfall (%)", "Queda de tensão (%)"),
        ], rs.iter().map(|r| vec![r.label.clone(), r.device.map_or("–".into(), |a| n(a, 0)), format!("{} {}", r.area, r.metal), n(units::length(us, r.length), 1),
            n(r.current, 1), r.ampacity.map_or("–".into(), |a| n(a, 1)), n(r.drop_pct, 2)]));
        view.contents.push(sec);
    }
    if let Some(scene) = p.scene.as_ref().filter(|s| s.objects.iter().any(|o| matches!(o.kind, solarcraft_scene::Kind::Building { .. })) || s.fields.iter().any(|f| !f.modules.is_empty())) {
        let (y, m, d) = input.date;
        let title = tr(l, "Dimensioned plan sheet", "Plano acotado", "Bemaßter Lageplan", "Planta cotada");
        let options = solarcraft_scene::io::dxf::SheetOptions { project: p.name.value.clone(), title: title.clone(), author: input.designer.clone(), date: format!("{y:04}-{m:02}-{d:02}"), ..Default::default() };
        if let Ok(svg) = solarcraft_scene::io::dxf::sheet_svg(scene, &options) {
            let mut sec = ContentSection::new("dimensioned_sheet", title);
            sec.figure(svg, "", view);
            view.contents.push(sec);
        }
    }
}
