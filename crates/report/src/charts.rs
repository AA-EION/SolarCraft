// SPDX-License-Identifier: GPL-3.0-or-later
//! SVG charts for reports (SolarCraft's own design). Rendered by Typst in
//! PDF and rasterised with resvg for DOCX, so both formats show the same chart.
use crate::i18n::Lang;
use std::fmt::Write;

pub const FONT: &str = "Source Sans 3";
/// CSS font-family value: the name must be quoted because "3" is not a valid identifier start.
const FONT_CSS: &str = "'Source Sans 3', sans-serif";
const INK: &str = "#1f2937";
const MUTED: &str = "#6b7280";
const GRID: &str = "#e5e7eb";
const BAR: &str = "#0f5c63";
const LOSS: &str = "#c2410c";
const GAIN: &str = "#15803d";

fn nice_step(max: f64) -> f64 {
    let raw = max / 5.0;
    let mag = 10f64.powf(raw.log10().floor());
    [1.0, 2.0, 2.5, 5.0, 10.0].iter().map(|m| m * mag).find(|s| *s >= raw).unwrap_or(10.0 * mag)
}

fn esc(s: &str) -> String { s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;") }

/// Up to two series with the same numeric x axis and caller-supplied tick labels.
pub fn time_lines(series: &[(String, Vec<(u32, f64)>)], ticks: &[(u32, &str)], unit: &str, lang: Lang) -> String {
    let points = || series.iter().flat_map(|(_, data)| data.iter().copied());
    let start = ticks.first().map_or(0, |tick| tick.0);
    let end = ticks.last().map_or(start + 1, |tick| tick.0).max(start + 1);
    let min = points().map(|(_, y)| y).fold(f64::INFINITY, f64::min);
    let max = points().map(|(_, y)| y).fold(f64::NEG_INFINITY, f64::max);
    let (min, max) = if min.is_finite() && max.is_finite() { (min, max.max(min + 1.0)) } else { (0.0, 1.0) };
    let x = |period: u32| 81.0 + 534.0 * (f64::from(period) - f64::from(start)) / f64::from(end - start);
    let y = |value: f64| 20.0 + 143.0 * (max - value) / (max - min);
    let mut svg = format!(r#"<svg xmlns="http://www.w3.org/2000/svg" width="640" height="220" viewBox="0 0 640 220" font-family="{FONT_CSS}">"#);
    for k in 0..=4 {
        let value = min + (max - min) * f64::from(k) / 4.0;
        let yy = y(value);
        let _ = write!(svg, r#"<line x1="81" x2="615" y1="{yy:.1}" y2="{yy:.1}" stroke="{GRID}"/><text x="74" y="{:.1}" font-size="10" fill="{MUTED}" text-anchor="end">{}</text>"#, yy + 4.0, esc(&lang.num(value, 1)));
    }
    let _ = write!(svg, r#"<text x="74" y="184" font-size="10" fill="{MUTED}" text-anchor="end">{}</text>"#, esc(unit));
    for &(period, label) in ticks {
        let _ = write!(svg, r#"<text x="{:.1}" y="184" font-size="11" fill="{INK}" text-anchor="middle">{}</text>"#, x(period), esc(label));
    }
    for (i, (label, data)) in series.iter().enumerate() {
        let color = [BAR, "#2563eb"][i % 2];
        if !label.is_empty() {
            let left = 81 + i * 250;
            let _ = write!(svg, r#"<rect x="{left}" y="201" width="9" height="9" fill="{color}"/><text x="{}" y="210" font-size="11" fill="{INK}">{}</text>"#, left + 15, esc(label));
        }
        let _ = write!(svg, r#"<polyline fill="none" stroke="{color}" stroke-width="2" points=""#);
        for &(period, value) in data { let _ = write!(svg, "{:.2},{:.2} ", x(period), y(value)); }
        svg.push_str("\"/>");
    }
    svg.push_str("</svg>");
    svg
}

/// A conservation diagram through one accounting boundary. Ribbon widths are
/// in kWh. The junction does not infer individual source-to-load paths.
pub fn balance_flow(inputs: &[(String, f64)], outputs: &[(String, f64)], lang: Lang) -> String {
    let left: Vec<_> = inputs.iter().filter(|(_, value)| *value > 1e-6).collect();
    let right: Vec<_> = outputs.iter().filter(|(_, value)| *value > 1e-6).collect();
    let total = |side: &[&(String, f64)]| side.iter().map(|(_, v)| v).sum::<f64>();
    let scale = 126.0 / total(&left).max(total(&right)).max(1.0);
    let colors = ["#0f766e", "#0369a1", "#a16207", "#6d28d9"];
    let mut svg = format!(r#"<svg xmlns="http://www.w3.org/2000/svg" width="700" height="260" viewBox="0 0 700 260" font-family="{FONT_CSS}">"#);
    for (side, to_right) in [(&left, false), (&right, true)] {
        let mut trunk = 38.0;
        for (i, (label, value)) in side.iter().enumerate() {
            let height = *value * scale;
            let color = colors[i % colors.len()];
            let outer = 25.0 + i as f64 * 26.0 + (trunk - 38.0);
            let (edge, centre, tx, anchor) = if to_right { (560, 354, 690, "end") } else { (140, 346, 10, "start") };
            let ctrl = (edge + centre) / 2;
            let _ = write!(svg, r#"<path d="M{edge},{outer:.2} C{ctrl},{outer:.2} {ctrl},{trunk:.2} {centre},{trunk:.2} L{centre},{:.2} C{ctrl},{:.2} {ctrl},{:.2} {edge},{:.2} Z" fill="{color}" fill-opacity="0.43"/>"#, trunk + height, trunk + height, outer + height, outer + height);
            let label_y = if height >= 14.0 { outer + 12.0 } else { outer + height + 11.0 };
            let _ = write!(svg, r#"<text x="{tx}" y="{label_y:.1}" text-anchor="{anchor}" font-size="11" fill="{INK}">{}</text><text x="{tx}" y="{:.1}" text-anchor="{anchor}" font-size="10" fill="{MUTED}">{} kWh</text>"#, esc(label), label_y + 12.0, esc(&lang.num(*value, 1)));
            trunk += height;
        }
    }
    let _ = write!(svg, r#"<rect x="346" y="38" width="8" height="{:.2}" fill="{INK}"/>"#, total(&left).max(total(&right)) * scale);
    svg.push_str("</svg>");
    svg
}

pub fn connections(rows: &[(String, String)], grid_label: &str) -> String {
    let height = rows.len() * 47 + 24;
    let mut svg = format!(r#"<svg xmlns="http://www.w3.org/2000/svg" width="700" height="{height}" viewBox="0 0 700 {height}" font-family="{FONT_CSS}">"#);
    let y1 = 31;
    let y2 = (rows.len() - 1) * 47 + y1;
    let _ = write!(svg, r#"<line x1="525" x2="525" y1="{y1}" y2="{y2}" stroke="{BAR}" stroke-width="2"/>"#);
    for (i, (modules, inverter)) in rows.iter().enumerate() {
        let y = i * 47 + 31;
        let label: String = inverter.chars().take(37).collect();
        let _ = write!(svg, r##"<rect x="12" y="{}" width="175" height="33" rx="6" fill="#ecf7f5" stroke="#b5d7d3"/><rect x="250" y="{}" width="215" height="33" rx="6" fill="#edf4fa" stroke="#adc5d9"/><path d="M187 {y}h63 M465 {y}h60" fill="none" stroke="{BAR}" stroke-width="1.5"/><text x="99" y="{}" font-size="12" text-anchor="middle" fill="{INK}">{}</text><text x="357" y="{}" font-size="12" text-anchor="middle" fill="{INK}">{}</text>"##, y - 16, y - 16, y + 4, esc(modules), y + 4, esc(&label));
    }
    let mid = (y1 + y2) / 2;
    let _ = write!(svg, r##"<path d="M525 {mid}h24" stroke="{BAR}" stroke-width="2"/><rect x="549" y="{}" width="140" height="33" rx="6" fill="#f3f4f6" stroke="#a6b0bc"/><text x="619" y="{}" font-size="12" text-anchor="middle" fill="{INK}">{}</text>"##, mid - 16, mid + 4, esc(grid_label));
    svg.push_str("</svg>");
    svg
}

/// The requested load and its sources, with unserved energy as a separate segment.
pub fn load_supply(series: &[(String, f64)], demand: f64, lang: Lang) -> String {
    let colors = ["#0f766e", "#6d28d9", "#2563eb", "#92400e", "#a3a3a3", "#be185d"];
    let shown = series.iter().zip(colors).filter(|((_, value), _)| *value > 1e-6);
    let height = 48 + 21 * shown.clone().count();
    let mut svg = format!(r#"<svg xmlns="http://www.w3.org/2000/svg" width="640" height="{height}" viewBox="0 0 640 {height}" font-family="{FONT_CSS}">"#);
    let mut x = 12.0;
    for (row, ((label, value), color)) in shown.enumerate() {
        let width = 616.0 * (value / demand).clamp(0.0, 1.0);
        let y = 49 + 21 * row;
        let _ = write!(svg, r#"<rect x="{x:.2}" y="5" width="{width:.2}" height="23" fill="{color}"/><rect x="12" y="{}" width="10" height="10" rx="2" fill="{color}"/><text x="29" y="{y}" font-size="13" fill="{INK}">{}</text><text x="628" y="{y}" text-anchor="end" font-size="13" fill="{INK}">{} kWh</text>"#, y - 10, esc(label), esc(&lang.num(*value, 1)));
        x += width;
    }
    svg.push_str("</svg>");
    svg
}

/// Cumulative cash flow. Include year zero and draw the zero crossing at the actual value.
pub fn cash_flow(series: &[(u32, f64)], currency: &str, lang: Lang) -> String {
    let last = series.last().map_or(1, |point| point.0.max(1));
    let lo = series.iter().map(|point| point.1).fold(0.0, f64::min);
    let hi = series.iter().map(|point| point.1).fold(0.0, f64::max);
    let x = |year| 115.0 + 500.0 * f64::from(year) / f64::from(last);
    let y = |amount| 20.0 + 155.0 * (hi - amount) / (hi - lo).max(1.0);
    let mut svg = format!(r#"<svg xmlns="http://www.w3.org/2000/svg" width="640" height="210" viewBox="0 0 640 210" font-family="{FONT_CSS}">"#);
    for level in [lo, hi].into_iter().filter(|&value| value != 0.0).chain([0.0]) {
        let yy = y(level);
        let _ = write!(svg, r#"<line x1="115" x2="615" y1="{yy:.1}" y2="{yy:.1}" stroke="{GRID}"/><text x="108" y="{:.1}" text-anchor="end" font-size="11" fill="{MUTED}">{}</text>"#, yy + 4.0, esc(&lang.num(level, 0)));
    }
    let end_label = esc(currency);
    let _ = write!(svg, r#"<line x1="115" x2="615" y1="{0:.1}" y2="{0:.1}" stroke="{MUTED}"/><text x="115" y="196" font-size="11" fill="{INK}">0</text><text x="615" y="196" text-anchor="end" font-size="11" fill="{INK}">{last}</text><text x="109" y="196" text-anchor="end" font-size="10" fill="{MUTED}">{end_label}</text><polyline fill="none" stroke="{BAR}" stroke-width="2" points=""#, y(0.0));
    for (year, value) in series { let _ = write!(svg, "{:.1},{:.1} ", x(*year), y(*value)); }
    svg.push_str("\"/></svg>");
    svg
}

/// Monthly bar chart. `values` in kWh.
pub fn monthly_bars(values: &[f64; 12], labels: [&str; 12], unit: &str, lang: Lang) -> String {
    let (w, h, l, r, t, b) = (640.0, 260.0, 56.0, 12.0, 16.0, 30.0);
    let max = values.iter().cloned().fold(0.0, f64::max).max(1.0);
    let step = nice_step(max);
    let top = (max / step).ceil() * step;
    let y = |v: f64| t + (h - t - b) * (1.0 - v / top);
    let mut s = String::new();
    let _ = write!(s, r#"<svg xmlns="http://www.w3.org/2000/svg" width="{w}" height="{h}" viewBox="0 0 {w} {h}" font-family="{FONT_CSS}">"#);
    let mut v = 0.0;
    while v <= top + 1e-9 {
        let yy = y(v);
        let _ = write!(s, r#"<line x1="{l}" y1="{yy:.1}" x2="{}" y2="{yy:.1}" stroke="{GRID}" stroke-width="1"/>"#, w - r);
        let _ = write!(s, r#"<text x="{}" y="{:.1}" font-size="11" fill="{MUTED}" text-anchor="end">{}</text>"#, l - 6.0, yy + 4.0, esc(&lang.num(v, 0)));
        v += step;
    }
    let _ = write!(s, r#"<text x="12" y="{}" font-size="11" fill="{MUTED}" transform="rotate(-90 12 {})" text-anchor="middle">{}</text>"#, (t + h - b) / 2.0, (t + h - b) / 2.0, esc(unit));
    let slot = (w - l - r) / 12.0;
    for (i, val) in values.iter().enumerate() {
        let x = l + slot * i as f64 + slot * 0.18;
        let bw = slot * 0.64;
        let yy = y(*val);
        let _ = write!(s, r#"<rect x="{x:.1}" y="{yy:.1}" width="{bw:.1}" height="{:.1}" rx="2" fill="{BAR}"/>"#, (h - b - yy).max(0.0));
        let _ = write!(s, r#"<text x="{:.1}" y="{}" font-size="11" fill="{INK}" text-anchor="middle">{}</text>"#, x + bw / 2.0, h - b + 16.0, esc(labels[i]));
    }
    s.push_str("</svg>");
    s
}

/// Stacked monthly bars. Each series is (label, kWh per month); series without energy are not drawn.
pub fn stacked_months(series: &[(String, [f64; 12])], labels: [&str; 12], unit: &str, lang: Lang) -> String {
    const COLORS: [&str; 6] = ["#0f766e", "#6d28d9", "#2563eb", "#c2410c", "#a16207", "#be185d"];
    let shown: Vec<_> = series.iter().zip(COLORS).filter(|((_, v), _)| v.iter().sum::<f64>() > 1e-9).collect();
    let (w, l, r, t, b) = (640.0, 56.0, 12.0, 16.0, 30.0);
    let h = 260.0 + 20.0 * shown.len().div_ceil(2) as f64;
    let plot_h = 260.0;
    let totals: Vec<f64> = (0..12).map(|m| shown.iter().map(|((_, v), _)| v[m].max(0.0)).sum()).collect();
    let max = totals.iter().cloned().fold(0.0, f64::max).max(1.0);
    let step = nice_step(max);
    let top = (max / step).ceil() * step;
    let y = |v: f64| t + (plot_h - t - b) * (1.0 - v / top);
    let mut s = String::new();
    let _ = write!(s, r#"<svg xmlns="http://www.w3.org/2000/svg" width="{w}" height="{h}" viewBox="0 0 {w} {h}" font-family="{FONT_CSS}">"#);
    let mut v = 0.0;
    while v <= top + 1e-9 {
        let yy = y(v);
        let _ = write!(s, r#"<line x1="{l}" y1="{yy:.1}" x2="{}" y2="{yy:.1}" stroke="{GRID}" stroke-width="1"/>"#, w - r);
        let _ = write!(s, r#"<text x="{}" y="{:.1}" font-size="11" fill="{MUTED}" text-anchor="end">{}</text>"#, l - 6.0, yy + 4.0, esc(&lang.num(v, 0)));
        v += step;
    }
    let mid = (t + plot_h - b) / 2.0;
    let _ = write!(s, r#"<text x="12" y="{mid}" font-size="11" fill="{MUTED}" transform="rotate(-90 12 {mid})" text-anchor="middle">{}</text>"#, esc(unit));
    let slot = (w - l - r) / 12.0;
    for (i, label) in labels.iter().enumerate() {
        let x = l + slot * i as f64 + slot * 0.18;
        let bw = slot * 0.64;
        let mut base = 0.0;
        for ((_, values), color) in &shown {
            let value = values[i].max(0.0);
            if value <= 0.0 { continue; }
            let (top_y, bottom_y) = (y(base + value), y(base));
            let _ = write!(s, r#"<rect x="{x:.1}" y="{top_y:.1}" width="{bw:.1}" height="{:.1}" fill="{color}"/>"#, (bottom_y - top_y).max(0.0));
            base += value;
        }
        let _ = write!(s, r#"<text x="{:.1}" y="{}" font-size="11" fill="{INK}" text-anchor="middle">{}</text>"#, x + bw / 2.0, plot_h - b + 16.0, esc(label));
    }
    for (k, ((label, _), color)) in shown.iter().enumerate() {
        let (x, yy) = (l + (k % 2) as f64 * 280.0, plot_h + 6.0 + (k / 2) as f64 * 20.0);
        let _ = write!(s, r#"<rect x="{x}" y="{yy}" width="11" height="11" rx="2" fill="{color}"/><text x="{}" y="{}" font-size="12" fill="{INK}">{}</text>"#, x + 17.0, yy + 10.0, esc(label));
    }
    s.push_str("</svg>");
    s
}

/// Source-resolved energy flow: sources on the left, uses on the right, one curved band per
/// (source, use) pair whose width follows the annual energy. Nodes are (label, kWh); `flows` are
/// (source index, use index, kWh). Flows under 0.5 kWh are left out.
pub fn plant_flow(sources: &[(String, f64)], uses: &[(String, f64)], flows: &[(usize, usize, f64)], lang: Lang) -> String {
    const COLORS: [&str; 6] = ["#0f766e", "#2563eb", "#a16207", "#6d28d9", "#be185d", "#475569"];
    let rows = sources.len().max(uses.len()).max(1);
    let h = rows as f64 * 62.0 + 24.0;
    let w = 700.0;
    let (lx, rx, nw, nh) = (10.0, 550.0, 140.0, 44.0);
    let pos = |count: usize, i: usize| (h - count as f64 * 62.0) / 2.0 + 12.0 + i as f64 * 62.0 + 9.0;
    let peak = flows.iter().map(|f| f.2).fold(0.0, f64::max).max(1.0);
    let mut svg = String::new();
    let _ = write!(svg, r#"<svg xmlns="http://www.w3.org/2000/svg" width="{w}" height="{h}" viewBox="0 0 {w} {h}" font-family="{FONT_CSS}">"#);
    let mut labels = String::new();
    for &(from, to, kwh) in flows {
        if kwh < 0.5 || from >= sources.len() || to >= uses.len() { continue; }
        let (y0, y1) = (pos(sources.len(), from) + nh / 2.0, pos(uses.len(), to) + nh / 2.0);
        let (x0, x1) = (lx + nw, rx);
        let width = (kwh / peak * 14.0).clamp(1.5, 14.0);
        let color = COLORS[from % COLORS.len()];
        let c = (x0 + x1) / 2.0;
        let _ = write!(svg, r#"<path d="M{x0},{y0:.1} C{c},{y0:.1} {c},{y1:.1} {x1},{y1:.1}" fill="none" stroke="{color}" stroke-opacity="0.55" stroke-width="{width:.1}"/>"#);
        // Point on the curve at t = 0.7; the label sits there so bands from different sources separate.
        let t = 0.7f64;
        let u = 1.0 - t;
        let px = u.powi(3) * x0 + 3.0 * u * u * t * c + 3.0 * u * t * t * c + t.powi(3) * x1;
        let py = u.powi(3) * y0 + 3.0 * u * u * t * y0 + 3.0 * u * t * t * y1 + t.powi(3) * y1;
        let _ = write!(labels, r##"<text x="{px:.1}" y="{:.1}" font-size="10" text-anchor="middle" fill="{INK}" stroke="#ffffff" stroke-width="3" paint-order="stroke">{}</text>"##, py + 3.5, esc(&lang.num(kwh, 0)));
    }
    svg.push_str(&labels);
    for (nodes, x, left) in [(sources, lx, true), (uses, rx, false)] {
        for (i, (label, value)) in nodes.iter().enumerate() {
            let y = pos(nodes.len(), i);
            let fill = if left { COLORS[i % COLORS.len()] } else { "#e5e7eb" };
            let (text, sub) = if left { ("#ffffff", "#ffffff") } else { (INK, MUTED) };
            let _ = write!(svg, r##"<rect x="{x}" y="{y:.1}" width="{nw}" height="{nh}" rx="6" fill="{fill}"/><text x="{}" y="{:.1}" font-size="12" font-weight="600" text-anchor="middle" fill="{text}">{}</text><text x="{}" y="{:.1}" font-size="11" text-anchor="middle" fill="{sub}">{} kWh</text>"##,
                x + nw / 2.0, y + 18.0, esc(&label.chars().take(24).collect::<String>()), x + nw / 2.0, y + 34.0, esc(&lang.num(*value, 0)));
        }
    }
    svg.push_str("</svg>");
    svg
}

/// Horizontal waterfall: `steps` = (label, value_after_step, is_total).
pub fn waterfall(steps: &[(String, f64, bool)], unit: &str, lang: Lang) -> String {
    let row = 22.0;
    let (w, l, r, t) = (640.0, 230.0, 70.0, 8.0);
    let h = t + row * steps.len() as f64 + 24.0;
    let max = steps.iter().map(|s| s.1).fold(0.0, f64::max).max(1.0);
    let x = |v: f64| l + (w - l - r) * (v / max);
    let mut s = String::new();
    let _ = write!(s, r#"<svg xmlns="http://www.w3.org/2000/svg" width="{w}" height="{h}" viewBox="0 0 {w} {h}" font-family="{FONT_CSS}">"#);
    let mut prev = 0.0;
    for (i, (label, v, total)) in steps.iter().enumerate() {
        let yy = t + row * i as f64;
        let _ = write!(s, r#"<text x="{}" y="{:.1}" font-size="11" fill="{INK}" text-anchor="end"{}>{}</text>"#, l - 8.0, yy + 14.0, if *total { r#" font-weight="600""# } else { "" }, esc(label));
        let (a, b, color) = if *total { (0.0, *v, BAR) } else if *v <= prev { (*v, prev, LOSS) } else { (prev, *v, GAIN) };
        let _ = write!(s, r#"<rect x="{:.1}" y="{:.1}" width="{:.1}" height="{}" rx="1.5" fill="{color}"/>"#, x(a), yy + 3.0, (x(b) - x(a)).max(0.8), row - 7.0);
        let txt = if *total { lang.num(*v, 0) } else { format!("{}{}", if v >= &prev { "+" } else { "" }, lang.num(v - prev, 0)) };
        let _ = write!(s, r#"<text x="{:.1}" y="{:.1}" font-size="11" fill="{MUTED}">{}</text>"#, x(b.max(a)) + 6.0, yy + 14.0, esc(&txt));
        prev = *v;
    }
    let _ = write!(s, r#"<text x="{}" y="{:.1}" font-size="11" fill="{MUTED}" text-anchor="end">{}</text>"#, w - 4.0, h - 6.0, esc(unit));
    s.push_str("</svg>");
    s
}

/// Roof plan: outline, obstacles and placed modules in roof-plane metres
/// (x along the eave, y up the slope; the eave is drawn at the bottom).
pub fn roof_plan(face: &solarcraft_geometry::layout::RoofFace, modules: &[solarcraft_geometry::poly::Rect], caption: &str, lang: Lang) -> String {
    let (mut x0, mut y0, mut x1, mut y1) = (f64::MAX, f64::MAX, f64::MIN, f64::MIN);
    for v in &face.outline { x0 = x0.min(v[0]); y0 = y0.min(v[1]); x1 = x1.max(v[0]); y1 = y1.max(v[1]); }
    if !(x1 > x0 && y1 > y0) { return String::new(); }
    let (w, pad) = (640.0, 36.0);
    let scale = ((w - 2.0 * pad) / (x1 - x0)).min(320.0 / (y1 - y0));
    let h = (y1 - y0) * scale + 2.0 * pad + 18.0;
    let px = |x: f64| pad + (x - x0) * scale;
    let py = |y: f64| pad + (y1 - y) * scale;
    let path = |pts: &[[f64; 2]]| pts.iter().enumerate().map(|(i, p)| format!("{}{:.1},{:.1}", if i == 0 { "M" } else { "L" }, px(p[0]), py(p[1]))).collect::<String>() + "Z";
    let mut s = String::new();
    let _ = write!(s, r#"<svg xmlns="http://www.w3.org/2000/svg" width="{w}" height="{h:.0}" viewBox="0 0 {w} {h:.0}" font-family="{FONT_CSS}">"#);
    let _ = write!(s, r##"<path d="{}" fill="#f3f4f6" stroke="{INK}" stroke-width="1.5"/>"##, path(&face.outline));
    for m in modules {
        let _ = write!(s, r##"<rect x="{:.1}" y="{:.1}" width="{:.1}" height="{:.1}" fill="{BAR}" stroke="#ffffff" stroke-width="0.6"/>"##, px(m.x0), py(m.y1), (m.x1 - m.x0) * scale, (m.y1 - m.y0) * scale);
    }
    for ob in &face.obstacles { let _ = write!(s, r##"<path d="{}" fill="#9ca3af" stroke="{INK}" stroke-width="1"/>"##, path(ob)); }
    // Eave dimension line.
    let yb = py(y0) + 14.0;
    let _ = write!(s, r#"<line x1="{:.1}" y1="{yb:.1}" x2="{:.1}" y2="{yb:.1}" stroke="{MUTED}" stroke-width="1"/>"#, px(x0), px(x1));
    let _ = write!(s, r#"<text x="{:.1}" y="{:.1}" font-size="11" fill="{MUTED}" text-anchor="middle">{} m</text>"#, (px(x0) + px(x1)) / 2.0, yb + 13.0, esc(&lang.num(x1 - x0, 2)));
    let _ = write!(s, r#"<text x="{pad}" y="16" font-size="11" fill="{INK}">{}</text>"#, esc(caption));
    s.push_str("</svg>");
    s
}

/// First day (0-based) of each month in the 365-day reference year.
const MONTH_START: [usize; 12] = [0, 31, 59, 90, 120, 151, 181, 212, 243, 273, 304, 334];
/// Sequential single-hue ramp (light to dark teal, matching the report palette).
const RAMP: [(f64, [f64; 3]); 3] = [(0.0, [241.0, 245.0, 244.0]), (0.5, [74.0, 163.0, 162.0]), (1.0, [11.0, 61.0, 68.0])];
const RAMP_LEVELS: usize = 32;

fn ramp_color(level: usize) -> String {
    let t = level as f64 / (RAMP_LEVELS - 1) as f64;
    let (a, b) = if t <= RAMP[1].0 { (RAMP[0], RAMP[1]) } else { (RAMP[1], RAMP[2]) };
    let u = ((t - a.0) / (b.0 - a.0)).clamp(0.0, 1.0);
    let ch = |i: usize| (a.1[i] + (b.1[i] - a.1[i]) * u).round() as u8;
    format!("#{:02x}{:02x}{:02x}", ch(0), ch(1), ch(2))
}

fn legend_decimals(max: f64) -> usize { if max >= 100.0 { 0 } else if max >= 10.0 { 1 } else { 2 } }

/// Carpet plot of one hourly channel: day of the year across, hour of the day down
/// (hour 0 at the top), colour for the value, with a colour scale on the right.
/// `grid[day][hour]`. Equal neighbouring colours are merged, so the SVG stays small.
#[allow(clippy::needless_range_loop)] // the hour indexes every day's row
pub fn heatmap(grid: &[[f64; 24]], unit: &str, months: [&str; 12], lang: Lang) -> String {
    let (w, h, left, right, top, bottom) = (640.0, 300.0, 36.0, 88.0, 12.0, 26.0);
    let days = grid.len().max(1);
    let (pw, ph) = (w - left - right, h - top - bottom);
    let cells = || grid.iter().flat_map(|day| day.iter().copied()).filter(|v| v.is_finite());
    let lo = cells().fold(0.0f64, f64::min);
    let hi = cells().fold(0.0f64, f64::max);
    let hi = if hi > lo { hi } else { lo + 1.0 };
    let level = |v: f64| (((v - lo) / (hi - lo)).clamp(0.0, 1.0) * (RAMP_LEVELS - 1) as f64).round() as usize;
    let (cw, ch) = (pw / days as f64, ph / 24.0);
    let mut s = format!(r#"<svg xmlns="http://www.w3.org/2000/svg" width="{w}" height="{h}" viewBox="0 0 {w} {h}" font-family="{FONT_CSS}" shape-rendering="crispEdges">"#);
    for hour in 0..24 {
        let y = top + ch * hour as f64;
        let mut day = 0;
        while day < days {
            let current = level(grid[day][hour]);
            let mut end = day + 1;
            while end < days && level(grid[end][hour]) == current { end += 1; }
            let _ = write!(s, r#"<rect x="{:.2}" y="{y:.2}" width="{:.2}" height="{:.2}" fill="{}"/>"#, left + cw * day as f64, cw * (end - day) as f64 + 0.3, ch + 0.3, ramp_color(current));
            day = end;
        }
    }
    s.push_str(r#"<g shape-rendering="auto">"#);
    for hour in [0usize, 6, 12, 18, 24] {
        let y = top + ch * hour as f64;
        let _ = write!(s, r#"<text x="{}" y="{:.1}" font-size="10" fill="{MUTED}" text-anchor="end">{hour}</text><line x1="{}" x2="{left}" y1="{y:.1}" y2="{y:.1}" stroke="{MUTED}"/>"#, left - 6.0, y + 3.5, left - 3.0);
    }
    for (month, name) in months.iter().enumerate() {
        let start = MONTH_START[month].min(days);
        let end = MONTH_START.get(month + 1).copied().unwrap_or(days).min(days);
        let x = left + cw * (start + end) as f64 / 2.0;
        let _ = write!(s, r#"<text x="{x:.1}" y="{:.1}" font-size="10" fill="{INK}" text-anchor="middle">{}</text>"#, h - bottom + 14.0, esc(name));
        if month > 0 { let tick = left + cw * start as f64; let _ = write!(s, r#"<line x1="{tick:.1}" x2="{tick:.1}" y1="{:.1}" y2="{:.1}" stroke="{MUTED}"/>"#, h - bottom, h - bottom + 3.0); }
    }
    let bar_x = w - right + 22.0;
    let bar_h = ph;
    for step in 0..RAMP_LEVELS {
        let y = top + bar_h * (1.0 - (step + 1) as f64 / RAMP_LEVELS as f64);
        let _ = write!(s, r#"<rect x="{bar_x}" y="{y:.2}" width="12" height="{:.2}" fill="{}" shape-rendering="crispEdges"/>"#, bar_h / RAMP_LEVELS as f64 + 0.3, ramp_color(step));
    }
    let digits = legend_decimals(hi.abs().max(lo.abs()));
    let _ = write!(s, r#"<text x="{}" y="{:.1}" font-size="10" fill="{INK}">{}</text><text x="{}" y="{:.1}" font-size="10" fill="{INK}">{}</text><text x="{bar_x}" y="{:.1}" font-size="10" fill="{MUTED}">{}</text>"#,
        bar_x + 16.0, top + 8.0, esc(&lang.num(hi, digits)), bar_x + 16.0, top + bar_h, esc(&lang.num(lo, digits)), top - 2.0, esc(unit));
    s.push_str("</g></svg>");
    s
}

/// Daily totals over the year (one value per day) as lines with a legend. Up to four series.
pub fn daily_lines(series: &[(String, Vec<f64>)], unit: &str, months: [&str; 12], lang: Lang) -> String {
    let colors = [BAR, "#2563eb", LOSS, "#a16207"];
    let (w, h, left, right, top, bottom) = (640.0, 230.0, 56.0, 12.0, 14.0, 52.0);
    let days = series.iter().map(|(_, values)| values.len()).max().unwrap_or(365).max(2);
    let max = series.iter().flat_map(|(_, values)| values.iter().copied()).filter(|v| v.is_finite()).fold(0.0f64, f64::max).max(1.0);
    let step = nice_step(max);
    let ymax = (max / step).ceil() * step;
    let x = |day: usize| left + (w - left - right) * day as f64 / (days - 1) as f64;
    let y = |value: f64| top + (h - top - bottom) * (1.0 - value / ymax);
    let mut s = format!(r#"<svg xmlns="http://www.w3.org/2000/svg" width="{w}" height="{h}" viewBox="0 0 {w} {h}" font-family="{FONT_CSS}">"#);
    let mut v = 0.0;
    while v <= ymax + 1e-9 {
        let yy = y(v);
        let _ = write!(s, r#"<line x1="{left}" x2="{}" y1="{yy:.1}" y2="{yy:.1}" stroke="{GRID}"/><text x="{}" y="{:.1}" font-size="10" fill="{MUTED}" text-anchor="end">{}</text>"#, w - right, left - 6.0, yy + 3.5, esc(&lang.num(v, 0)));
        v += step;
    }
    let _ = write!(s, r#"<text x="{}" y="{:.1}" font-size="10" fill="{MUTED}">{}</text>"#, 4, top - 3.0, esc(unit));
    for (month, name) in months.iter().enumerate() {
        let start = MONTH_START[month].min(days - 1);
        let end = MONTH_START.get(month + 1).copied().unwrap_or(days).min(days - 1);
        let _ = write!(s, r#"<text x="{:.1}" y="{:.1}" font-size="10" fill="{INK}" text-anchor="middle">{}</text>"#, (x(start) + x(end)) / 2.0, h - bottom + 14.0, esc(name));
    }
    for (index, (label, values)) in series.iter().enumerate() {
        let color = colors[index % colors.len()];
        let _ = write!(s, r#"<polyline fill="none" stroke="{color}" stroke-width="1.4" stroke-linejoin="round" points=""#);
        for (day, value) in values.iter().enumerate() { let _ = write!(s, "{:.1},{:.1} ", x(day), y(*value)); }
        s.push_str("\"/>");
        let lx = left + 150.0 * index as f64;
        let _ = write!(s, r#"<rect x="{lx}" y="{}" width="9" height="9" fill="{color}"/><text x="{}" y="{}" font-size="11" fill="{INK}">{}</text>"#, h - 14.0, lx + 14.0, h - 6.0, esc(label));
    }
    s.push_str("</svg>");
    s
}

/// Tornado chart of the NPV: one bar per variable from its lowest to its highest NPV around the base case.
/// `rows` = (label, npv_low, npv_high), largest swing first.
pub fn tornado(rows: &[(String, f64, f64)], base: f64, currency: &str, lang: Lang) -> String {
    let (w, l, r, t, row) = (640.0, 190.0, 24.0, 22.0, 24.0);
    let h = t + row * rows.len() as f64 + 26.0;
    let lo = rows.iter().map(|x| x.1).fold(base, f64::min);
    let hi = rows.iter().map(|x| x.2).fold(base, f64::max);
    let x = |v: f64| l + (w - l - r) * (v - lo) / (hi - lo).max(1e-9);
    let mut svg = format!(r#"<svg xmlns="http://www.w3.org/2000/svg" width="{w}" height="{h}" viewBox="0 0 {w} {h}" font-family="{FONT_CSS}">"#);
    let _ = write!(svg, r#"<text x="{l}" y="12" font-size="11" fill="{MUTED}">{} ({})</text>"#, esc(&lang.num(base, 0)), esc(currency));
    for (i, (label, low, high)) in rows.iter().enumerate() {
        let y = t + row * i as f64;
        let _ = write!(svg, r#"<text x="{}" y="{:.1}" text-anchor="end" font-size="12" fill="{INK}">{}</text>"#, l - 8.0, y + 15.0, esc(label));
        let _ = write!(svg, r#"<rect x="{:.1}" y="{y:.1}" width="{:.1}" height="18" fill="{LOSS}"/><rect x="{:.1}" y="{y:.1}" width="{:.1}" height="18" fill="{GAIN}"/>"#,
            x(*low), (x(base) - x(*low)).max(0.0), x(base), (x(*high) - x(base)).max(0.0));
        let _ = write!(svg, r#"<text x="{:.1}" y="{:.1}" text-anchor="end" font-size="10" fill="{MUTED}">{}</text><text x="{:.1}" y="{:.1}" font-size="10" fill="{MUTED}">{}</text>"#,
            x(*low) - 3.0, y + 13.0, esc(&lang.num(*low, 0)), x(*high) + 3.0, y + 13.0, esc(&lang.num(*high, 0)));
    }
    let _ = write!(svg, r#"<line x1="{0:.1}" x2="{0:.1}" y1="{1}" y2="{2}" stroke="{INK}"/></svg>"#, x(base), t - 4.0, h - 22.0);
    svg
}

/// Data of a user-defined chart (RPT-009): the app aggregates the channels, this draws them.
pub struct CustomChart {
    pub kind: solarcraft_model::report::ChartKind,
    pub title: String,
    pub x_labels: Vec<String>,
    /// (legend label, one value per x label).
    pub series: Vec<(String, Vec<f64>)>,
    pub unit: String,
    pub y_max: Option<f64>,
}

/// Most bars a bar chart draws; use a coarser aggregation or a shorter range beyond it.
pub const MAX_CHART_BARS: usize = 800;

const SERIES_COLORS: [&str; 6] = [BAR, "#2563eb", LOSS, "#a16207", "#7c3aed", GAIN];

/// Line, bar, stacked-bar or area chart of one or more channels on a shared axis.
pub fn custom_chart(chart: &CustomChart, lang: Lang) -> String {
    use solarcraft_model::report::ChartKind;
    let (w, h, left, right, top) = (640.0, 300.0, 60.0, 14.0, if chart.title.is_empty() { 20.0 } else { 34.0 });
    let legend_rows = chart.series.len().div_ceil(3).max(1);
    let bottom = 30.0 + 16.0 * legend_rows as f64;
    let count = chart.x_labels.len().max(1);
    let stacked = chart.kind == ChartKind::StackedBar;
    let finite = |v: f64| if v.is_finite() { v } else { 0.0 };
    let high = if stacked {
        (0..count).map(|i| chart.series.iter().map(|(_, v)| finite(v.get(i).copied().unwrap_or(0.0)).max(0.0)).sum::<f64>()).fold(0.0, f64::max)
    } else { chart.series.iter().flat_map(|(_, v)| v.iter().copied()).map(finite).fold(0.0, f64::max) };
    let low = if stacked || matches!(chart.kind, ChartKind::Bar | ChartKind::Area) { chart.series.iter().flat_map(|(_, v)| v.iter().copied()).map(finite).fold(0.0, f64::min).min(0.0) }
        else { chart.series.iter().flat_map(|(_, v)| v.iter().copied()).map(finite).fold(f64::INFINITY, f64::min).min(0.0) };
    let low = if low.is_finite() { low } else { 0.0 };
    let max = chart.y_max.filter(|m| *m > low).unwrap_or(high).max(low + 1e-9);
    let step = nice_step((max - low).max(1e-9));
    let ymin = (low / step).floor() * step;
    let ymax = if chart.y_max.is_some() { max } else { ((max / step).ceil() * step).max(ymin + step) };
    let y = |v: f64| top + (h - top - bottom) * (1.0 - (v.clamp(ymin, ymax) - ymin) / (ymax - ymin));
    let slot = (w - left - right) / count as f64;
    let x_center = |i: usize| left + slot * (i as f64 + 0.5);
    let mut s = format!(r#"<svg xmlns="http://www.w3.org/2000/svg" width="{w}" height="{h}" viewBox="0 0 {w} {h}" font-family="{FONT_CSS}">"#);
    if !chart.title.is_empty() { let _ = write!(s, r#"<text x="{left}" y="18" font-size="13" font-weight="600" fill="{INK}">{}</text>"#, esc(&chart.title)); }
    let decimals = if step < 1.0 { 2 } else if step < 10.0 { 1 } else { 0 };
    let mut v = ymin;
    while v <= ymax + step * 1e-6 {
        let yy = y(v);
        let _ = write!(s, r#"<line x1="{left}" x2="{}" y1="{yy:.1}" y2="{yy:.1}" stroke="{GRID}"/><text x="{}" y="{:.1}" font-size="10" fill="{MUTED}" text-anchor="end">{}</text>"#, w - right, left - 6.0, yy + 3.5, esc(&lang.num(v, decimals)));
        v += step;
    }
    let _ = write!(s, r#"<text x="4" y="{:.1}" font-size="10" fill="{MUTED}">{}</text>"#, top - 6.0, esc(&chart.unit));
    let every = count.div_ceil(12).max(1);
    for (i, label) in chart.x_labels.iter().enumerate().filter(|(i, _)| i % every == 0) {
        let _ = write!(s, r#"<text x="{:.1}" y="{:.1}" font-size="10" fill="{INK}" text-anchor="middle">{}</text>"#, x_center(i), h - bottom + 14.0, esc(label));
    }
    let zero = y(0.0);
    match chart.kind {
        ChartKind::Line | ChartKind::Area => for (k, (_, values)) in chart.series.iter().enumerate() {
            let color = SERIES_COLORS[k % SERIES_COLORS.len()];
            let pts: Vec<(f64, f64)> = values.iter().enumerate().map(|(i, &v)| (x_center(i), y(finite(v)))).collect();
            if pts.is_empty() { continue; }
            if chart.kind == ChartKind::Area {
                let _ = write!(s, r#"<polygon fill="{color}" fill-opacity="0.25" stroke="none" points="{:.1},{zero:.1} "#, pts[0].0);
                for (px, py) in &pts { let _ = write!(s, "{px:.1},{py:.1} "); }
                let _ = write!(s, r#"{:.1},{zero:.1}"/>"#, pts[pts.len() - 1].0);
            }
            let _ = write!(s, r#"<polyline fill="none" stroke="{color}" stroke-width="1.6" stroke-linejoin="round" points=""#);
            for (px, py) in &pts { let _ = write!(s, "{px:.1},{py:.1} "); }
            s.push_str("\"/>");
        },
        ChartKind::Bar | ChartKind::StackedBar => {
            let n = chart.series.len().max(1);
            let group = slot * 0.8;
            let bar = if stacked { group } else { group / n as f64 };
            for i in 0..count {
                let mut base = 0.0;
                for (k, (_, values)) in chart.series.iter().enumerate() {
                    let value = finite(values.get(i).copied().unwrap_or(0.0));
                    let color = SERIES_COLORS[k % SERIES_COLORS.len()];
                    let x0 = if stacked { x_center(i) - group / 2.0 } else { x_center(i) - group / 2.0 + bar * k as f64 };
                    let (from, to) = if stacked { let f = base; base += value; (f, base) } else { (0.0, value) };
                    let (y1, y2) = (y(from.max(to)), y(from.min(to)));
                    let _ = write!(s, r#"<rect x="{x0:.2}" y="{y1:.1}" width="{:.2}" height="{:.1}" fill="{color}"/>"#, bar.max(0.3), (y2 - y1).max(0.0));
                }
            }
        }
    }
    for (k, (label, _)) in chart.series.iter().enumerate() {
        let color = SERIES_COLORS[k % SERIES_COLORS.len()];
        let (lx, ly) = (left + 190.0 * (k % 3) as f64, h - bottom + 28.0 + 16.0 * (k / 3) as f64);
        let _ = write!(s, r#"<rect x="{lx}" y="{}" width="9" height="9" fill="{color}"/><text x="{}" y="{ly}" font-size="11" fill="{INK}">{}</text>"#, ly - 9.0, lx + 14.0, esc(label));
    }
    s.push_str("</svg>");
    s
}

#[cfg(test)]
mod custom_tests {
    use super::*;
    use solarcraft_model::report::ChartKind;
    #[test]
    fn every_kind_draws_valid_svg() {
        for kind in [ChartKind::Line, ChartKind::Bar, ChartKind::StackedBar, ChartKind::Area] {
            let chart = CustomChart { kind, title: "T & U".into(), x_labels: (1..=12).map(|m| m.to_string()).collect(),
                series: vec![("A".into(), (0..12).map(f64::from).collect()), ("B".into(), vec![3.0; 12])], unit: "kWh".into(), y_max: None };
            let svg = custom_chart(&chart, Lang::De);
            assert!(svg.starts_with("<svg") && svg.ends_with("</svg>") && svg.contains("T &amp; U"), "{kind:?}");
            assert!(resvg::usvg::Tree::from_str(&svg, &resvg::usvg::Options::default()).is_ok(), "{kind:?}");
        }
    }
}
