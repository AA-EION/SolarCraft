// SPDX-License-Identifier: GPL-3.0-or-later
//! Editable single-line diagram (ELEC-009): `single_line_get`, `single_line_update` and
//! `single_line_render`. The diagram is generated from the plant, protection devices and cable plan;
//! once saved, its positions, labels and added elements persist in the project.
use crate::{e, open, save, Result};
use serde_json::{json, Value};
use solarcraft_model::single_line::{self, Edge, Node, SingleLine};
use std::path::Path;

fn bad(m: impl std::fmt::Display) -> crate::AppError { e("INVALID_ARGUMENT", m) }

/// `single_line_get {file, generated?}`: the saved diagram, or the generated one when none is saved
/// (or when `generated` is true, the diagram the plant implies now).
pub fn get(path: &Path, params: &Value) -> Result<Value> {
    let (_, p) = open(path)?;
    let fresh = params.get("generated").and_then(Value::as_bool).unwrap_or(false);
    let sl = if fresh { single_line::generate(&p) } else { single_line::effective(&p) };
    Ok(json!({"saved": p.single_line.is_some(), "nodes": sl.nodes.len(), "edges": sl.edges.len(), "single_line": sl}))
}

#[derive(serde::Deserialize)]
struct NodePatch { id: String, x: Option<f64>, y: Option<f64>, label: Option<String>, detail: Option<String> }

fn list<T: serde::de::DeserializeOwned>(params: &Value, key: &str) -> Result<Vec<T>> {
    match params.get(key) {
        None | Some(Value::Null) => Ok(vec![]),
        Some(v) => serde_json::from_value(v.clone()).map_err(|x| bad(format!("{key}: {x}"))),
    }
}

/// `single_line_update {file, mode, ...}`. Modes: `set` (`single_line`: the full diagram),
/// `regenerate` (generate from the plant, keeping saved positions, labels and added elements),
/// `reset` (drop the saved diagram), and `patch` (default: `nodes` [{id, x?, y?, label?, detail?}],
/// `add_nodes`, `add_edges`, `remove_nodes` [ids], `remove_edges` [[from, to]]).
pub fn update(path: &Path, params: &Value) -> Result<Value> {
    let (mut store, mut p) = open(path)?;
    let mode = params.get("mode").and_then(Value::as_str).unwrap_or("patch");
    match mode {
        "reset" => p.single_line = None,
        "regenerate" => {
            let fresh = single_line::generate(&p);
            p.single_line = Some(match &p.single_line { Some(saved) => single_line::merge(saved, fresh), None => fresh });
        }
        "set" => {
            let sl: SingleLine = serde_json::from_value(params.get("single_line").cloned().ok_or_else(|| bad("'single_line' is required for mode set"))?).map_err(|x| bad(format!("single_line: {x}")))?;
            sl.validate().map_err(bad)?;
            p.single_line = Some(sl);
        }
        "patch" => {
            let mut sl = single_line::effective(&p);
            for n in list::<NodePatch>(params, "nodes")? {
                let node = sl.nodes.iter_mut().find(|x| x.id == n.id).ok_or_else(|| e("NOT_FOUND", format!("no diagram element '{}'", n.id)))?;
                if let Some(x) = n.x { node.x = x; }
                if let Some(y) = n.y { node.y = y; }
                if let Some(t) = n.label { node.label = t; }
                if let Some(t) = n.detail { node.detail = t; }
            }
            let ids: Vec<String> = list(params, "remove_nodes")?;
            sl.nodes.retain(|n| !ids.contains(&n.id));
            sl.edges.retain(|x| !ids.contains(&x.from) && !ids.contains(&x.to));
            let gone: Vec<[String; 2]> = list(params, "remove_edges")?;
            sl.edges.retain(|x| !gone.iter().any(|g| g[0] == x.from && g[1] == x.to));
            for mut n in list::<Node>(params, "add_nodes")? { n.user = true; sl.nodes.push(n); }
            for mut x in list::<Edge>(params, "add_edges")? { x.user = true; sl.edges.push(x); }
            sl.validate().map_err(bad)?;
            p.single_line = Some(sl);
        }
        other => return Err(bad(format!("unknown mode '{other}'; use patch, set, regenerate or reset"))),
    }
    save(&mut store, &p, "single_line")?;
    let sl = single_line::effective(&p);
    Ok(json!({"saved": p.single_line.is_some(), "nodes": sl.nodes.len(), "edges": sl.edges.len(), "single_line": sl}))
}

/// `single_line_render {file, format?: "svg"|"pdf", output?, lang?}`: the diagram drawn with
/// geometric symbols; SVG is returned inline when no output file is given.
pub fn render(path: &Path, params: &Value) -> Result<Value> {
    let (_, p) = open(path)?;
    let sl = single_line::effective(&p);
    if sl.is_empty() { return Err(e("EMPTY", "the project has no inverter or grid connection to draw")); }
    let lang = solarcraft_report::i18n::Lang::parse(params.get("lang").and_then(Value::as_str).unwrap_or("en")).ok_or_else(|| bad("unknown language"))?;
    let svg = solarcraft_report::single_line_svg(&sl, lang);
    let format = params.get("format").and_then(Value::as_str).unwrap_or("svg");
    let output = params.get("output").and_then(Value::as_str).map(Path::new);
    let bytes = match format {
        "svg" => svg.clone().into_bytes(),
        "pdf" => solarcraft_report::pdf::render_svg_page(&svg, (2026, 1, 1)).map_err(|m| e("REPORT", m))?,
        other => return Err(bad(format!("unknown format '{other}'; use svg or pdf"))),
    };
    match output {
        Some(out) => {
            std::fs::write(out, &bytes).map_err(|x| e("EXPORT", x))?;
            Ok(json!({"format": format, "file": out, "bytes": bytes.len(), "nodes": sl.nodes.len(), "edges": sl.edges.len()}))
        }
        None if format == "svg" => Ok(json!({"format": "svg", "svg": svg, "bytes": bytes.len(), "nodes": sl.nodes.len(), "edges": sl.edges.len()})),
        None => Err(bad("'output' is required for pdf")),
    }
}
