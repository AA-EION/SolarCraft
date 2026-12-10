// SPDX-License-Identifier: GPL-3.0-or-later
//! COLLADA 1.4.1 export (INT-011), for visualisation in Blender, SketchUp, Rhino and viewers.
//!
//! The asset is `Z_UP` with unit `meter`, the same axes as the scene, so coordinates are written
//! unchanged. Each object or module field is one geometry and one node (named by its
//! identifier); its faces are triangulated with the same kernel as the glTF export (equal
//! triangle counts) and grouped by role into `<triangles>` sets, each bound to a Lambert material
//! per object class (roof, wall, floor, opening, obstacle, crown, trunk, terrain, module,
//! imported). Export only: SolarCraft definitions (strings, parameters, properties) are not carried.
use super::{items, role_name, role_rgb, sanitize, Fidelity, Format};
use crate::mesh;
use std::fmt::Write;

fn id(prefix: &str, s: &str) -> String { format!("{prefix}-{}", sanitize(s)) }

fn floats(v: &[f64]) -> String { v.iter().map(|x| format!("{x}")).collect::<Vec<_>>().join(" ") }

pub fn export(s: &crate::Scene) -> (Vec<u8>, Fidelity) {
    let mut fid = Fidelity::new(Format::Dae, "export");
    fid.axes = "COLLADA Z_UP: x east, y north, z up, unit meter (no conversion)".into();
    fid.georeference = "none in the file (COLLADA has no georeference); the scene origin is the model origin".into();
    fid.lost("SolarCraft object parameters, properties, module strings and field definitions: COLLADA carries triangulated geometry and materials only");
    let mut roles_used: Vec<&'static str> = vec![];
    let (mut geoms, mut nodes) = (String::new(), String::new());
    for it in items(s) {
        let faces: Vec<&mesh::Face> = it.faces.iter().filter(|f| f.outer.len() >= 3).collect();
        if faces.is_empty() { continue; }
        let gid = id("geo", &it.id);
        let mut pos: Vec<f64> = vec![];
        let mut nrm: Vec<f64> = vec![];
        let mut groups: Vec<(&'static str, Vec<usize>)> = vec![];
        let mut vertex = 0usize;
        let mut roles: Vec<&'static str> = faces.iter().map(|f| role_name(f, it.field.is_some())).collect();
        roles.sort_unstable();
        roles.dedup();
        for role in roles {
            let mut idx = vec![];
            for f in faces.iter().filter(|f| role_name(f, it.field.is_some()) == role) {
                let n = mesh::normal(&f.outer);
                for t in mesh::triangulate(f) {
                    fid.triangles += 1;
                    for p in t { pos.extend_from_slice(&p); nrm.extend_from_slice(&n); idx.push(vertex); vertex += 1; }
                }
            }
            if !idx.is_empty() { if !roles_used.contains(&role) { roles_used.push(role); } groups.push((role, idx)); }
        }
        if pos.is_empty() { continue; }
        fid.faces += it.faces.len();
        let _ = write!(geoms, "<geometry id=\"{gid}\" name=\"{}\"><mesh>", xml(&it.name));
        let _ = write!(geoms, "<source id=\"{gid}-pos\"><float_array id=\"{gid}-pos-array\" count=\"{}\">{}</float_array><technique_common><accessor source=\"#{gid}-pos-array\" count=\"{}\" stride=\"3\"><param name=\"X\" type=\"float\"/><param name=\"Y\" type=\"float\"/><param name=\"Z\" type=\"float\"/></accessor></technique_common></source>", pos.len(), floats(&pos), pos.len() / 3);
        let _ = write!(geoms, "<source id=\"{gid}-nrm\"><float_array id=\"{gid}-nrm-array\" count=\"{}\">{}</float_array><technique_common><accessor source=\"#{gid}-nrm-array\" count=\"{}\" stride=\"3\"><param name=\"X\" type=\"float\"/><param name=\"Y\" type=\"float\"/><param name=\"Z\" type=\"float\"/></accessor></technique_common></source>", nrm.len(), floats(&nrm), nrm.len() / 3);
        let _ = write!(geoms, "<vertices id=\"{gid}-vtx\"><input semantic=\"POSITION\" source=\"#{gid}-pos\"/></vertices>");
        for (role, idx) in &groups {
            let _ = write!(geoms, "<triangles material=\"mat-{role}\" count=\"{}\"><input semantic=\"VERTEX\" source=\"#{gid}-vtx\" offset=\"0\"/><input semantic=\"NORMAL\" source=\"#{gid}-nrm\" offset=\"0\"/><p>{}</p></triangles>",
                idx.len() / 3, idx.iter().map(usize::to_string).collect::<Vec<_>>().join(" "));
        }
        geoms.push_str("</mesh></geometry>");
        let binds: String = groups.iter().map(|(r, _)| format!("<instance_material symbol=\"mat-{r}\" target=\"#mat-{r}\"/>")).collect();
        let _ = write!(nodes, "<node id=\"{}\" name=\"{}\" type=\"NODE\"><instance_geometry url=\"#{gid}\"><bind_material><technique_common>{binds}</technique_common></bind_material></instance_geometry></node>", id("node", &it.id), xml(&it.id));
    }
    let mut fx = String::new();
    let mut mats = String::new();
    for r in &roles_used {
        let c = role_rgb(r);
        let _ = write!(fx, "<effect id=\"fx-{r}\"><profile_COMMON><technique sid=\"common\"><lambert><diffuse><color>{} {} {} {}</color></diffuse><transparent opaque=\"A_ONE\"><color>1 1 1 {}</color></transparent></lambert></technique></profile_COMMON></effect>", c[0], c[1], c[2], c[3], c[3]);
        let _ = write!(mats, "<material id=\"mat-{r}\" name=\"{r}\"><instance_effect url=\"#fx-{r}\"/></material>");
    }
    let out = format!("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<COLLADA xmlns=\"http://www.collada.org/2005/11/COLLADASchema\" version=\"1.4.1\">\
        <asset><contributor><authoring_tool>SolarCraft</authoring_tool></contributor><created>1970-01-01T00:00:00Z</created><modified>1970-01-01T00:00:00Z</modified><unit name=\"meter\" meter=\"1\"/><up_axis>Z_UP</up_axis></asset>\
        <library_effects>{fx}</library_effects><library_materials>{mats}</library_materials><library_geometries>{geoms}</library_geometries>\
        <library_visual_scenes><visual_scene id=\"scene\" name=\"SolarCraft\">{nodes}</visual_scene></library_visual_scenes><scene><instance_visual_scene url=\"#scene\"/></scene></COLLADA>\n");
    (out.into_bytes(), fid)
}

fn xml(s: &str) -> String { s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;") }

#[cfg(test)]
mod tests {
    use super::*;
    use crate::io::tests::sample;

    #[test]
    fn collada_is_well_formed_z_up_meter_and_matches_the_gltf_triangles() {
        let s = sample();
        let (bytes, fid) = export(&s);
        let (_, gfid) = crate::io::gltf::export(&s, false);
        assert_eq!(fid.triangles, gfid.triangles);
        let text = String::from_utf8(bytes).unwrap();
        let doc = roxmltree::Document::parse(&text).expect("COLLADA parses as XML");
        let root = doc.root_element();
        assert_eq!(root.tag_name().name(), "COLLADA");
        assert_eq!(root.attribute("version"), Some("1.4.1"));
        let find = |n: &str| doc.descendants().find(|e| e.has_tag_name(n)).unwrap();
        assert_eq!(find("up_axis").text(), Some("Z_UP"));
        assert_eq!(find("unit").attribute("meter"), Some("1"));
        let counted: usize = doc.descendants().filter(|e| e.has_tag_name("triangles")).map(|e| e.attribute("count").unwrap().parse::<usize>().unwrap()).sum();
        assert_eq!(counted, fid.triangles);
        // Every `<p>` holds 3 indices per triangle, within the vertex arrays.
        for t in doc.descendants().filter(|e| e.has_tag_name("triangles")) {
            let n: usize = t.attribute("count").unwrap().parse().unwrap();
            let p = t.children().find(|e| e.has_tag_name("p")).unwrap().text().unwrap();
            assert_eq!(p.split_whitespace().count(), 3 * n);
            assert!(t.attribute("material").unwrap().starts_with("mat-"));
        }
        // Materials per object class and node per scene item.
        let mats: Vec<&str> = doc.descendants().filter(|e| e.has_tag_name("material")).filter_map(|e| e.attribute("name")).collect();
        for m in ["roof", "wall", "module", "terrain", "crown", "trunk"] { assert!(mats.contains(&m), "{m} missing from {mats:?}"); }
        assert_eq!(doc.descendants().filter(|e| e.has_tag_name("node")).count(), super::items(&s).len());
        // Ids are unique xs:ID values.
        let mut ids: Vec<&str> = doc.descendants().filter_map(|e| e.attribute("id")).collect();
        let n = ids.len();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), n);
        // Every referenced material and geometry exists.
        for u in doc.descendants().filter_map(|e| e.attribute("url").or(e.attribute("target"))) { assert!(ids.contains(&&u[1..]), "{u}"); }
    }
}
