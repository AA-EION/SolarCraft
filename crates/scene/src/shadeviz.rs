// SPDX-License-Identifier: GPL-3.0-or-later
//! Shading visualisation (LAY-015): shade animation frames for one day (shadow
//! polygons on the roof faces and the shaded fraction of every module), the
//! number of hours each module is shaded per month, and the annual
//! loss-by-module heat map as SVG and PNG.
//!
//! Sun positions come from the caller (azimuth clockwise from true north), so
//! the scene crate needs no calendar: the app computes them from the site.
use crate::mesh::{self, add, dot, scale, sub, Role};
use crate::place::Frame;
use crate::shade::{occluders, substring_samples, ShadeOptions, MODULE_OWNER};
use crate::view::loss_color;
use crate::{Scene, P2, V3};
use rayon::prelude::*;
use serde::Serialize;
use solarcraft_shading::{sun_dir, Bvh};
use std::collections::HashMap;

#[derive(Debug, Clone, Serialize)]
pub struct ShadowPolygon {
    pub face: String,
    pub points: Vec<V3>,
    /// Share of the beam the shadow removes (1 for opaque, less under tree crowns).
    pub opacity: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct ModuleShadow { pub id: String, pub shaded_fraction: f64 }

#[derive(Debug, Clone, Serialize)]
pub struct ShadeFrame {
    pub step: usize,
    /// Free label from the caller (local mean solar time, "HH:MM").
    pub label: String,
    pub elevation_deg: f64,
    pub azimuth_deg: f64,
    pub shadows: Vec<ShadowPolygon>,
    /// Modules with any shade; the others are fully lit.
    pub modules: Vec<ModuleShadow>,
    /// Mean shaded fraction over all modules of all fields.
    pub mean_shaded_fraction: f64,
}

/// Convex clip: subject polygon (any simple ring) clipped by a convex counter-clockwise polygon.
fn clip(subject: &[P2], convex: &[P2]) -> Vec<P2> {
    let mut out = subject.to_vec();
    for i in 0..convex.len() {
        if out.is_empty() { break; }
        let (a, b) = (convex[i], convex[(i + 1) % convex.len()]);
        let side = |p: P2| (b[0] - a[0]) * (p[1] - a[1]) - (b[1] - a[1]) * (p[0] - a[0]);
        let input = std::mem::take(&mut out);
        for j in 0..input.len() {
            let (p, q) = (input[j], input[(j + 1) % input.len()]);
            let (sp, sq) = (side(p), side(q));
            if sp >= 0.0 { out.push(p); }
            if (sp >= 0.0) != (sq >= 0.0) { let t = sp / (sp - sq); out.push([p[0] + (q[0] - p[0]) * t, p[1] + (q[1] - p[1]) * t]); }
        }
    }
    out
}

fn area2(p: &[P2]) -> f64 { solarcraft_geometry::poly::ring_area(p) }

/// Shadow of triangle `t` on the plane of `frame` (sun direction `d`): the part of the triangle above the
/// plane, projected along the beam, as a 2D polygon in face coordinates.
fn project(t: [V3; 3], fr: &Frame, d: V3) -> Option<Vec<P2>> {
    let nd = dot(fr.n, d);
    if nd <= 1e-6 { return None; }
    let h = t.map(|p| dot(sub(p, fr.o), fr.n));
    if h.iter().all(|x| *x <= 1e-4) { return None; }
    // Clip the triangle by the half-space h ≥ 1e-4.
    let mut poly: Vec<(V3, f64)> = vec![];
    for i in 0..3 {
        let (a, b) = ((t[i], h[i]), (t[(i + 1) % 3], h[(i + 1) % 3]));
        if a.1 >= 1e-4 { poly.push(a); }
        if (a.1 >= 1e-4) != (b.1 >= 1e-4) { let s = (1e-4 - a.1) / (b.1 - a.1); poly.push((add(a.0, scale(sub(b.0, a.0), s)), 1e-4)); }
    }
    if poly.len() < 3 { return None; }
    let mut ring: Vec<P2> = poly.iter().map(|(p, hh)| fr.to2(sub(*p, scale(d, hh / nd)))).collect();
    if area2(&ring) < 0.0 { ring.reverse(); }
    Some(ring)
}

fn ccw_ring(mut r: Vec<P2>) -> Vec<P2> { if area2(&r) < 0.0 { r.reverse(); } r }

/// Frames for the given sun positions `(label, elevation, azimuth from true north)`.
pub fn shade_frames(scene: &Scene, suns: &[(String, f64, f64)], opt: &ShadeOptions) -> Vec<ShadeFrame> {
    let tris = occluders(scene);
    let bvh = Bvh::from_triangles(&tris);
    let faces: Vec<(mesh::Face, Frame, Vec<P2>)> = scene.objects.iter().filter(|o| !o.hidden && scene.layer_visible(&o.layer)).flat_map(mesh::faces)
        .filter(|f| f.role == Role::Roof).map(|f| { let fr = Frame::of(&f); let o: Vec<P2> = ccw_ring(f.outer.iter().map(|p| fr.to2(*p)).collect()); (f, fr, o) }).collect();
    let mods: Vec<(usize, &crate::place::ModuleField, &crate::place::PlacedModule)> = scene.fields.iter().flat_map(|f| f.modules.iter().map(move |m| (0, f, m))).collect();
    let owner_of = |k: usize| MODULE_OWNER + k as u32;
    suns.iter().enumerate().map(|(step, (label, el, az_true))| {
        let az = (az_true - scene.georef.true_north_deg).rem_euclid(360.0);
        let mut frame = ShadeFrame { step, label: label.clone(), elevation_deg: *el, azimuth_deg: *az_true, shadows: vec![], modules: vec![], mean_shaded_fraction: 0.0 };
        if *el <= 0.0 { return frame; }
        let d = sun_dir(*el, az);
        for (face, fr, outline) in &faces {
            if dot(fr.n, d) <= 1e-6 { continue; }
            let (mut lo, mut hi) = ([f64::MAX; 2], [f64::MIN; 2]);
            for p in outline { for k in 0..2 { lo[k] = lo[k].min(p[k]); hi[k] = hi[k].max(p[k]); } }
            for t in &tris {
                let Some(poly) = project([t.a, t.b, t.c], fr, d) else { continue };
                if poly.iter().all(|p| p[0] < lo[0]) || poly.iter().all(|p| p[0] > hi[0]) || poly.iter().all(|p| p[1] < lo[1]) || poly.iter().all(|p| p[1] > hi[1]) { continue; }
                let cut = clip(outline, &poly);
                if cut.len() >= 3 && area2(&cut).abs() > 1e-5 {
                    frame.shadows.push(ShadowPolygon { face: face.id.clone(), points: cut.iter().map(|p| fr.to3(*p, 0.0)).collect(), opacity: t.opacity as f64 });
                }
            }
        }
        let fractions: Vec<f64> = mods.par_iter().enumerate().map(|(k, (_, f, m))| {
            if dot(d, m.normal) <= 0.0 { return 0.0; }
            let pts: Vec<V3> = substring_samples(m, f.module.bypass_diodes, opt).into_iter().flatten().collect();
            pts.iter().map(|p| 1.0 - bvh.transmittance(*p, d, owner_of(k))).sum::<f64>() / pts.len().max(1) as f64
        }).collect();
        frame.modules = mods.iter().zip(&fractions).filter(|(_, f)| **f > 1e-6).map(|((_, _, m), f)| ModuleShadow { id: m.id.clone(), shaded_fraction: *f }).collect();
        frame.mean_shaded_fraction = fractions.iter().sum::<f64>() / fractions.len().max(1) as f64;
        frame
    }).collect()
}

#[derive(Debug, Clone, Serialize)]
pub struct ModuleFrequency {
    pub id: String,
    pub field: String,
    /// Hours per month with at least `threshold` of the module shaded.
    pub shaded_hours: [f64; 12],
    /// Hours per month weighted by the shaded fraction.
    pub shaded_equivalent_hours: [f64; 12],
    pub total_shaded_hours: f64,
}

/// Hours shaded per month for every module. `suns`: one entry per hour `(month 0–11, elevation, azimuth from true north)`.
/// Tree crowns take their seasonal transparency of the month.
pub fn shade_frequency(scene: &Scene, suns: &[(usize, f64, f64)], threshold: f64, opt: &ShadeOptions) -> Vec<ModuleFrequency> {
    let mut out: Vec<ModuleFrequency> = scene.fields.iter().flat_map(|f| f.modules.iter().map(move |m| ModuleFrequency { id: m.id.clone(), field: f.id.clone(), shaded_hours: [0.0; 12], shaded_equivalent_hours: [0.0; 12], total_shaded_hours: 0.0 })).collect();
    for month in 0..12 {
        let sc = scene.at_month(month);
        let bvh = Bvh::from_triangles(&occluders(&sc));
        let mut bins: HashMap<(i64, i64), usize> = HashMap::new();
        let mut dirs: Vec<V3> = vec![];
        let mut weight: Vec<f64> = vec![];
        for &(_, el, az_true) in suns.iter().filter(|s| s.0 == month && s.1 > 0.0) {
            let az = (az_true - sc.georef.true_north_deg).rem_euclid(360.0);
            let key = ((el / opt.bin_deg).round() as i64, (az / opt.bin_deg).round() as i64);
            let next = dirs.len();
            let b = *bins.entry(key).or_insert(next);
            if b == next { dirs.push(sun_dir((key.0 as f64 * opt.bin_deg).max(0.01), key.1 as f64 * opt.bin_deg)); weight.push(0.0); }
            weight[b] += 1.0;
        }
        let mods: Vec<&crate::place::PlacedModule> = sc.fields.iter().flat_map(|f| f.modules.iter()).collect();
        let diodes: Vec<u32> = sc.fields.iter().flat_map(|f| f.modules.iter().map(move |_| f.module.bypass_diodes)).collect();
        let rows: Vec<(f64, f64)> = mods.par_iter().enumerate().map(|(k, m)| {
            let pts: Vec<V3> = substring_samples(m, diodes[k], opt).into_iter().flatten().collect();
            let (mut hours, mut eq) = (0.0, 0.0);
            for (b, d) in dirs.iter().enumerate() {
                if dot(*d, m.normal) <= 0.0 { continue; }
                let frac = pts.iter().map(|p| 1.0 - bvh.transmittance(*p, *d, MODULE_OWNER + k as u32)).sum::<f64>() / pts.len().max(1) as f64;
                if frac >= threshold.max(1e-9) { hours += weight[b]; }
                eq += frac * weight[b];
            }
            (hours, eq)
        }).collect();
        for (k, (h, e)) in rows.into_iter().enumerate() { out[k].shaded_hours[month] = h; out[k].shaded_equivalent_hours[month] = e; out[k].total_shaded_hours += h; }
    }
    out
}

/// Plan-view heat map of annual loss per module (`losses`: module id → %), as SVG with a colour scale.
pub fn heatmap_svg(scene: &Scene, losses: &HashMap<String, f64>, title: &str) -> String {
    let (lo, hi, polys, outlines) = plan(scene);
    let (w, h) = (900.0, 640.0);
    let (sw, sh) = (hi[0] - lo[0], hi[1] - lo[1]);
    let k = ((w - 80.0) / sw.max(1e-6)).min((h - 120.0) / sh.max(1e-6));
    let px = |p: P2| format!("{:.1},{:.1}", 40.0 + (p[0] - lo[0]) * k, 70.0 + (hi[1] - p[1]) * k);
    let esc = |s: &str| s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;");
    let mut s = format!("<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{w}\" height=\"{h}\" viewBox=\"0 0 {w} {h}\"><title>{t}</title><rect width=\"100%\" height=\"100%\" fill=\"#f4f5f7\"/><text x=\"40\" y=\"28\" font-family=\"sans-serif\" font-size=\"16\">{t}</text>", t = esc(title));
    for o in &outlines { s += &format!("<polygon points=\"{}\" fill=\"#e6e8ec\" stroke=\"#9aa1ab\" stroke-width=\"0.8\"/>", o.iter().map(|p| px(*p)).collect::<Vec<_>>().join(" ")); }
    for (id, ring) in &polys {
        let loss = losses.get(id).copied().unwrap_or(0.0);
        let c = loss_color(loss);
        s += &format!("<polygon points=\"{}\" fill=\"rgb({},{},{})\" stroke=\"#fff\" stroke-width=\"0.5\"><title>{} {:.2} %</title></polygon>", ring.iter().map(|p| px(*p)).collect::<Vec<_>>().join(" "), c[0], c[1], c[2], esc(id), loss);
    }
    for i in 0..=20 {
        let c = loss_color(i as f64);
        s += &format!("<rect x=\"{}\" y=\"{}\" width=\"14\" height=\"14\" fill=\"rgb({},{},{})\"/>", 40 + i * 14, h - 36.0, c[0], c[1], c[2]);
    }
    s += &format!("<text x=\"40\" y=\"{y}\" font-family=\"sans-serif\" font-size=\"11\">0 %</text><text x=\"{x}\" y=\"{y}\" font-family=\"sans-serif\" font-size=\"11\">20 % annual beam loss</text><text x=\"{nx}\" y=\"28\" font-family=\"sans-serif\" font-size=\"12\">N ↑</text></svg>", y = h - 8.0, x = 40 + 20 * 14 - 60, nx = w - 50.0);
    s
}

/// Same map as a PNG (no text: the scale is the colour strip at the bottom).
pub fn heatmap_png(scene: &Scene, losses: &HashMap<String, f64>, width: usize, height: usize) -> Vec<u8> {
    let (lo, hi, polys, outlines) = plan(scene);
    let k = ((width as f64 - 40.0) / (hi[0] - lo[0]).max(1e-6)).min((height as f64 - 70.0) / (hi[1] - lo[1]).max(1e-6));
    let mut rgb = vec![[244u8, 245, 247]; width * height];
    let to = |p: P2| [20.0 + (p[0] - lo[0]) * k, 20.0 + (hi[1] - p[1]) * k];
    let mut fill = |ring: &[P2], c: [u8; 3]| {
        let q: Vec<P2> = ring.iter().map(|p| to(*p)).collect();
        let (y0, y1) = (q.iter().map(|p| p[1]).fold(f64::MAX, f64::min).floor().max(0.0) as usize, (q.iter().map(|p| p[1]).fold(f64::MIN, f64::max).ceil() as usize).min(height - 1));
        for y in y0..=y1 {
            let yy = y as f64 + 0.5;
            let mut xs: Vec<f64> = (0..q.len()).filter_map(|i| { let (a, b) = (q[i], q[(i + 1) % q.len()]); ((a[1] > yy) != (b[1] > yy)).then(|| a[0] + (yy - a[1]) / (b[1] - a[1]) * (b[0] - a[0])) }).collect();
            xs.sort_by(f64::total_cmp);
            for pair in xs.chunks(2) { if let [x0, x1] = pair { for x in (x0.round().max(0.0) as usize)..(x1.round().max(0.0) as usize).min(width) { rgb[y * width + x] = c; } } }
        }
    };
    for o in &outlines { fill(o, [226, 228, 232]); }
    for (id, ring) in &polys { fill(ring, loss_color(losses.get(id).copied().unwrap_or(0.0))); }
    for i in 0..width.saturating_sub(40) { let c = loss_color(i as f64 / (width - 40) as f64 * 20.0); for y in height - 24..height - 8 { rgb[y * width + 20 + i] = c; } }
    crate::view::Raster { width, height, rgb: rgb.into_iter().flatten().collect(), ids: vec![0; width * height], names: vec![], legend: vec![], north: [0.0, -1.0] }.png()
}

type PlanData = ([f64; 2], [f64; 2], Vec<(String, Vec<P2>)>, Vec<Vec<P2>>);

fn plan(scene: &Scene) -> PlanData {
    let polys: Vec<(String, Vec<P2>)> = scene.fields.iter().flat_map(|f| f.modules.iter().map(|m| (m.id.clone(), m.corners.iter().map(|c| [c[0], c[1]]).collect()))).collect();
    let outlines: Vec<Vec<P2>> = scene.objects.iter().filter(|o| !o.hidden).flat_map(mesh::faces).filter(|f| f.role == Role::Floor).map(|f| f.outer.iter().map(|p| [p[0], p[1]]).collect()).collect();
    let (mut lo, mut hi) = ([f64::MAX; 2], [f64::MIN; 2]);
    for p in polys.iter().flat_map(|(_, r)| r).chain(outlines.iter().flatten()) { for k in 0..2 { lo[k] = lo[k].min(p[k]); hi[k] = hi[k].max(p[k]); } }
    if lo[0] > hi[0] { lo = [0.0; 2]; hi = [1.0; 2]; }
    (lo, hi, polys, outlines)
}
