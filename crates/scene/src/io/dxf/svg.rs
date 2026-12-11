// SPDX-License-Identifier: GPL-3.0-or-later
//! The dimensioned DXF sheet drawn as an SVG figure (RPT-013): the plan layers
//! (`SC_PLAN_*`), module outlines, string routes and the `SC_SHEET_*` frame, title block and
//! dimension groups of the file `export_sheet` writes, read back from the DXF text so the figure
//! and the CAD sheet cannot disagree. 3D faces are not drawn.
use super::read::entities;
use super::SheetOptions;
use crate::Scene;
use std::collections::HashMap;
use std::fmt::Write;

fn color(layer: &str) -> &'static str {
    match layer {
        "SC_SHEET_FRAME" | "SC_SHEET_TITLE" => "#111827",
        "SC_SHEET_DIM" | "SC_PLAN_DIMENSIONS" => "#0f766e",
        "SC_PLAN_ROOF" => "#b91c1c",
        "SC_PLAN_WALL" | "SC_PLAN_OBSTACLE" | "SC_PLAN_IMPORTED" => "#4b5563",
        "SC_PLAN_MODULES" => "#1d4ed8",
        "SC_PLAN_STRINGS" => "#15803d",
        _ => "#374151",
    }
}

enum Prim { Line([f64; 2], [f64; 2]), Poly(Vec<[f64; 2]>, bool), Text([f64; 2], f64, f64, String) }

fn esc(s: &str) -> String { s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;") }

fn collect(ents: &[super::read::Ent], blocks: &HashMap<String, Vec<super::read::Ent>>, off: [f64; 2], out: &mut Vec<(String, Prim)>, depth: usize) {
    let num = |e: &[(i32, &str)], c: i32| e.iter().find(|x| x.0 == c).and_then(|x| x.1.parse::<f64>().ok()).unwrap_or(0.0);
    let mut i = 0;
    while i < ents.len() {
        let (kind, e) = (&ents[i].0, &ents[i].1);
        let layer = e.iter().find(|x| x.0 == 8).map_or("0", |x| x.1).to_string();
        let keep = layer.starts_with("SC_PLAN") || layer.starts_with("SC_SHEET");
        match *kind {
            "LINE" if keep => out.push((layer, Prim::Line([num(e, 10) + off[0], num(e, 20) + off[1]], [num(e, 11) + off[0], num(e, 21) + off[1]]))),
            "TEXT" if keep => out.push((layer, Prim::Text([num(e, 10) + off[0], num(e, 20) + off[1]], num(e, 40), num(e, 50), e.iter().find(|x| x.0 == 1).map_or("", |x| x.1).to_string()))),
            "POLYLINE" => {
                let closed = num(e, 70) as i64 & 1 == 1;
                let mut pts = vec![];
                let mut j = i + 1;
                while j < ents.len() && ents[j].0 == "VERTEX" { pts.push([num(&ents[j].1, 10) + off[0], num(&ents[j].1, 20) + off[1]]); j += 1; }
                if j < ents.len() && ents[j].0 == "SEQEND" { j += 1; }
                if keep && pts.len() >= 2 { out.push((layer, Prim::Poly(pts, closed))); }
                i = j;
                continue;
            }
            "INSERT" if depth < 4 => {
                if let Some(b) = e.iter().find(|x| x.0 == 2).and_then(|x| blocks.get(x.1)) { collect(b, blocks, [off[0] + num(e, 10), off[1] + num(e, 20)], out, depth + 1); }
            }
            _ => {}
        }
        i += 1;
    }
}

/// SVG (width 1000 px, paper aspect) of DXF text written by `export_sheet`.
pub fn render_dxf(bytes: &[u8], scale: f64) -> Result<String, String> {
    let text = String::from_utf8_lossy(bytes);
    let lines: Vec<&str> = text.lines().collect();
    let pairs: Vec<(i32, &str)> = lines.as_chunks::<2>().0.iter().map(|c| (c[0].trim().parse().unwrap_or(-1), c[1].trim())).collect();
    let section = |name: &str| -> Option<&[(i32, &str)]> {
        let a = pairs.iter().position(|(c, v)| *c == 2 && *v == name)?;
        let b = pairs[a..].iter().position(|(c, v)| *c == 0 && *v == "ENDSEC").map_or(pairs.len(), |k| a + k);
        Some(&pairs[a + 1..b])
    };
    let ents = entities(section("ENTITIES").ok_or("no ENTITIES section")?);
    let mut blocks: HashMap<String, Vec<super::read::Ent>> = HashMap::new();
    if let Some(bp) = section("BLOCKS") {
        let mut cur: Option<(String, Vec<super::read::Ent>)> = None;
        for en in entities(bp) {
            match en.0 {
                "BLOCK" => cur = Some((en.1.iter().find(|x| x.0 == 2).map_or("", |x| x.1).to_string(), vec![])),
                "ENDBLK" => { if let Some((n, v)) = cur.take() { blocks.insert(n, v); } }
                _ => { if let Some(c) = cur.as_mut() { c.1.push(en); } }
            }
        }
    }
    let mut prims = vec![];
    collect(&ents, &blocks, [0.0, 0.0], &mut prims, 0);
    let frame: Vec<[f64; 2]> = prims.iter().filter(|(l, _)| l == "SC_SHEET_FRAME").flat_map(|(_, p)| match p { Prim::Poly(v, _) => v.clone(), _ => vec![] }).collect();
    let pts: Vec<[f64; 2]> = if frame.is_empty() { prims.iter().flat_map(|(_, p)| match p { Prim::Line(a, b) => vec![*a, *b], Prim::Poly(v, _) => v.clone(), Prim::Text(a, ..) => vec![*a] }).collect() } else { frame };
    if pts.is_empty() { return Err("the sheet has no drawing".into()); }
    let (mut lo, mut hi) = ([f64::MAX; 2], [f64::MIN; 2]);
    for p in &pts { for k in 0..2 { lo[k] = lo[k].min(p[k]); hi[k] = hi[k].max(p[k]); } }
    let (w, h) = ((hi[0] - lo[0]).max(1e-6), (hi[1] - lo[1]).max(1e-6));
    let width = 1000.0;
    let k = width / w;
    let height = h * k;
    let px = |p: [f64; 2]| ((p[0] - lo[0]) * k, (hi[1] - p[1]) * k);
    let stroke = (0.25 * scale / 1000.0 * k).max(0.5);
    let mut svg = format!(r##"<svg xmlns="http://www.w3.org/2000/svg" width="{width:.0}" height="{height:.0}" viewBox="0 0 {width:.0} {height:.0}" font-family="'Source Sans 3', sans-serif"><rect width="{width:.0}" height="{height:.0}" fill="#ffffff"/>"##);
    for (layer, p) in &prims {
        let c = color(layer);
        match p {
            Prim::Line(a, b) => { let (a, b) = (px(*a), px(*b)); let _ = write!(svg, r#"<line x1="{:.2}" y1="{:.2}" x2="{:.2}" y2="{:.2}" stroke="{c}" stroke-width="{stroke:.2}"/>"#, a.0, a.1, b.0, b.1); }
            Prim::Poly(v, closed) => {
                let d: Vec<String> = v.iter().map(|q| { let q = px(*q); format!("{:.2},{:.2}", q.0, q.1) }).collect();
                let tag = if *closed { "polygon" } else { "polyline" };
                let fill = if layer == "SC_PLAN_MODULES" { "#dbeafe" } else { "none" };
                let _ = write!(svg, r#"<{tag} points="{}" fill="{fill}" stroke="{c}" stroke-width="{stroke:.2}"/>"#, d.join(" "));
            }
            Prim::Text(a, hgt, rot, t) => {
                if t.is_empty() { continue; }
                let q = px(*a);
                let _ = write!(svg, r#"<text x="{:.2}" y="{:.2}" font-size="{:.2}" fill="{c}" transform="rotate({:.2} {:.2} {:.2})">{}</text>"#, q.0, q.1, (hgt * k).max(3.0), -rot, q.0, q.1, esc(t));
            }
        }
    }
    svg.push_str("</svg>");
    Ok(svg)
}

/// The sheet of `scene` as an SVG figure (same options as `export_sheet`).
pub fn sheet_svg(s: &Scene, options: &SheetOptions) -> Result<String, String> {
    let (bytes, _) = super::export_sheet(s, options)?;
    let scale = super::sheet::build(s, options)?.scale;
    render_dxf(&bytes, scale)
}
