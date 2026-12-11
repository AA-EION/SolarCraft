// SPDX-License-Identifier: GPL-3.0-or-later
//! Offline in-app help and the optional update check (CAT-012).
//!
//! The user documentation is compiled into the application: `topics` lists it, `search` ranks
//! sections by the words of a query, and `topic` returns a topic (or one section of it) as
//! Markdown for the shell to render. Nothing here touches the network.
//!
//! **Update check.** Off by default and without a default address. `update_check` reads one
//! manifest, only when called with `confirm_network: true`, from the address the user set in the
//! options (`update_manifest_url`) or passed explicitly. A `file://` address reads a local file
//! and needs no network consent. The manifest is JSON
//! `{"latest": "0.2.0", "released": "2026-01-31", "notes": "...", "download_url": "..."}`. The
//! check only compares versions and reports; it never downloads or installs anything and sends no
//! project data (the request carries no query string and no identifying headers).
use crate::{e, Result};
use serde_json::{json, Value};

/// (id, source file, Markdown). The bundled documents.
const DOCS: &[(&str, &str, &str)] = &[
    ("user/install", "docs/user/install.md", include_str!("../../../docs/user/install.md")),
    ("user/cli", "docs/user/cli.md", include_str!("../../../docs/user/cli.md")),
    ("user/options", "docs/user/options.md", include_str!("../../../docs/user/options.md")),
    ("user/site-climate", "docs/user/site-climate.md", include_str!("../../../docs/user/site-climate.md")),
    ("catalog", "docs/catalog.md", include_str!("../../../docs/catalog.md")),
    ("cable-protection", "docs/cable-protection.md", include_str!("../../../docs/cable-protection.md")),
    ("electrical-protection", "docs/electrical-protection.md", include_str!("../../../docs/electrical-protection.md")),
    ("results-and-reports", "docs/results-and-reports.md", include_str!("../../../docs/results-and-reports.md")),
];

struct Section { heading: String, level: usize, start: usize, end: usize }

fn title(md: &str) -> String { md.lines().find_map(|l| l.strip_prefix("# ")).unwrap_or("Untitled").trim().to_string() }

/// Heading sections of a Markdown text (the text before the first heading is the "Introduction").
fn sections(md: &str) -> Vec<Section> {
    let mut out: Vec<Section> = vec![];
    let (mut offset, mut fenced) = (0usize, false);
    for line in md.split_inclusive('\n') {
        if line.trim_start().starts_with("```") { fenced = !fenced; }
        let level = line.chars().take_while(|c| *c == '#').count();
        if !fenced && (1..=6).contains(&level) && line[level..].starts_with(' ') {
            if let Some(last) = out.last_mut() { last.end = offset; }
            out.push(Section { heading: line[level..].trim().to_string(), level, start: offset, end: md.len() });
        } else if out.is_empty() && !line.trim().is_empty() {
            out.push(Section { heading: "Introduction".into(), level: 1, start: 0, end: md.len() });
        }
        offset += line.len();
    }
    out
}

fn anchor(heading: &str) -> String {
    heading.to_lowercase().chars().map(|c| if c.is_alphanumeric() { c } else { '-' }).collect::<String>().split('-').filter(|x| !x.is_empty()).collect::<Vec<_>>().join("-")
}

/// The bundled topics with their titles and section headings.
pub fn topics() -> Value {
    json!({"topics": DOCS.iter().map(|(id, src, md)| json!({"id": id, "title": title(md), "source": src, "bytes": md.len(),
        "sections": sections(md).iter().map(|s| json!({"heading": s.heading, "anchor": anchor(&s.heading), "level": s.level})).collect::<Vec<_>>()})).collect::<Vec<_>>()})
}

fn words(q: &str) -> Vec<String> { q.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(str::to_lowercase).collect() }

/// Rank sections of every topic for `query` (every word must occur in the section or its topic
/// title). Heading matches count 10, title matches 3, body matches 1 each (at most 5 per word).
pub fn search(query: &str, limit: usize) -> Result<Value> {
    let ws = words(query);
    if ws.is_empty() { return Err(e("INVALID_ARGUMENT", "query must contain a word")); }
    let mut hits: Vec<(usize, Value)> = vec![];
    for (id, _, md) in DOCS {
        let doc_title = title(md);
        for s in sections(md) {
            let body = &md[s.start..s.end];
            let (lb, lh, lt) = (body.to_lowercase(), s.heading.to_lowercase(), doc_title.to_lowercase());
            if !ws.iter().all(|w| lb.contains(w.as_str()) || lt.contains(w.as_str())) { continue; }
            let score: usize = ws.iter().map(|w| (if lh.contains(w.as_str()) { 10 } else { 0 }) + (if lt.contains(w.as_str()) { 3 } else { 0 }) + lb.matches(w.as_str()).count().min(5)).sum();
            let snippet = body.lines().find(|l| { let ll = l.to_lowercase(); ws.iter().any(|w| ll.contains(w.as_str())) && !l.starts_with('#') }).unwrap_or("").trim();
            let snippet: String = snippet.chars().take(200).collect();
            hits.push((score, json!({"topic": id, "title": doc_title, "section": s.heading, "anchor": anchor(&s.heading), "score": score, "snippet": snippet})));
        }
    }
    hits.sort_by(|a, b| b.0.cmp(&a.0).then(a.1["topic"].as_str().cmp(&b.1["topic"].as_str())));
    let total = hits.len();
    let results: Vec<Value> = hits.into_iter().take(limit.clamp(1, 100)).map(|h| h.1).collect();
    Ok(json!({"query": query, "total": total, "results": results}))
}

/// A topic as Markdown, or one section of it (by heading text or anchor) with its subsections.
pub fn topic(id: &str, section: Option<&str>) -> Result<Value> {
    let (_, src, md) = DOCS.iter().find(|d| d.0 == id).ok_or_else(|| e("NOT_FOUND", format!("no help topic '{id}'; use help_topics")))?;
    let Some(want) = section else { return Ok(json!({"id": id, "title": title(md), "source": src, "markdown": md})); };
    let secs = sections(md);
    let key = anchor(want);
    let i = secs.iter().position(|s| anchor(&s.heading) == key).ok_or_else(|| e("NOT_FOUND", format!("topic '{id}' has no section '{want}'")))?;
    let mut end = secs[i].end;
    for s in &secs[i + 1..] { if s.level <= secs[i].level { end = s.start; break; } }
    Ok(json!({"id": id, "title": title(md), "section": secs[i].heading, "source": src, "markdown": &md[secs[i].start..end]}))
}

// ---------------------------------------------------------------- update check

fn version_parts(v: &str) -> Option<Vec<u64>> {
    let core = v.trim().trim_start_matches('v').split(['-', '+']).next()?;
    let parts: Vec<u64> = core.split('.').map(|p| p.parse().ok()).collect::<Option<_>>()?;
    (!parts.is_empty() && parts.len() <= 4).then_some(parts)
}

fn newer(latest: &[u64], current: &[u64]) -> bool {
    let n = latest.len().max(current.len());
    (0..n).map(|i| (latest.get(i).copied().unwrap_or(0), current.get(i).copied().unwrap_or(0))).find(|(a, b)| a != b).is_some_and(|(a, b)| a > b)
}

fn read_manifest(url: &str) -> Result<String> {
    if let Some(path) = url.strip_prefix("file://") {
        // file:///C:/x on Windows keeps its leading slash off.
        let p = if cfg!(windows) { path.trim_start_matches('/') } else { path };
        return std::fs::read_to_string(p).map_err(|x| e("UPDATE_CHECK_READ", format!("{p}: {x}")));
    }
    let agent: ureq::Agent = ureq::Agent::config_builder().timeout_global(Some(std::time::Duration::from_secs(10))).user_agent("SolarCraft").build().into();
    let mut resp = agent.get(url).call().map_err(|x| e("UPDATE_CHECK_NETWORK", x))?;
    let body = resp.body_mut().read_to_string().map_err(|x| e("UPDATE_CHECK_NETWORK", x))?;
    if body.len() > 256 * 1024 { return Err(e("UPDATE_CHECK_FORMAT", "the manifest is larger than 256 kB")); }
    Ok(body)
}

/// Read the update manifest and compare versions. `url` overrides the configured address. A
/// network address needs `confirm_network`; there is no default address and no background check.
pub fn update_check(url: Option<&str>, confirm_network: bool, current: &str) -> Result<Value> {
    let url = url.map(str::to_string).or_else(crate::report_ops::update_manifest_url)
        .ok_or_else(|| e("NOT_CONFIGURED", "no update address is set; add update_manifest_url in the options (the check is off by default)"))?;
    let local = url.starts_with("file://");
    if !local && !confirm_network { return Err(e("CONSENT_REQUIRED", format!("confirm_network must be true: this reads {url} (no project data is sent)"))); }
    if !local && !(url.starts_with("https://") || url.starts_with("http://")) { return Err(e("INVALID_ARGUMENT", "the update address must start with https://, http:// or file://")); }
    let text = read_manifest(&url)?;
    let m: Value = serde_json::from_str(&text).map_err(|x| e("UPDATE_CHECK_FORMAT", format!("the manifest is not valid JSON: {x}")))?;
    let latest = m["latest"].as_str().ok_or_else(|| e("UPDATE_CHECK_FORMAT", "the manifest needs a \"latest\" version text"))?;
    let (l, c) = (version_parts(latest).ok_or_else(|| e("UPDATE_CHECK_FORMAT", format!("'{latest}' is not a version number")))?, version_parts(current).unwrap_or_default());
    let text_of = |k: &str| m.get(k).and_then(Value::as_str).map(|s| s.chars().take(2000).collect::<String>());
    Ok(json!({"checked": url, "current": current, "latest": latest, "update_available": newer(&l, &c), "released": text_of("released"), "notes": text_of("notes"), "download_url": text_of("download_url"),
        "note": "Nothing was downloaded or installed."}))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_bundled_topic_has_a_title_and_search_finds_sections() {
        let t = topics();
        let list = t["topics"].as_array().unwrap();
        assert!(list.len() >= 8);
        for x in list { assert!(!x["title"].as_str().unwrap().is_empty() && x["bytes"].as_u64().unwrap() > 200, "{x}"); }
        let r = search("autosave interval", 5).unwrap();
        let first = &r["results"][0];
        assert_eq!(first["topic"], "user/options", "{r}");
        assert!(first["snippet"].as_str().unwrap().to_lowercase().contains("autosave"));
        assert_eq!(search("zzzzqqq", 5).unwrap()["total"], 0);
        assert!(search("  ", 5).is_err());
    }

    #[test]
    fn topic_returns_markdown_and_single_sections() {
        let all = topic("user/options", None).unwrap();
        assert!(all["markdown"].as_str().unwrap().starts_with("# Options"));
        let sec = topic("user/options", Some("Options (PRJ-018)")).unwrap();
        let md = sec["markdown"].as_str().unwrap();
        assert!(md.starts_with("## Options (PRJ-018)") && md.contains("autosave_interval_s"));
        assert!(topic("user/options", Some("no such section")).is_err());
        assert_eq!(topic("nope", None).unwrap_err().code, "NOT_FOUND");
    }

    #[test]
    fn update_check_is_off_by_default_needs_consent_and_reads_a_local_manifest() {
        let dir = std::env::temp_dir().join(format!("sc-update-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        // No configured address (the test does not set SOLARCRAFT_CONFIG options): refused without a URL.
        assert!(matches!(update_check(Some("https://updates.invalid/manifest.json"), false, "0.1.0").unwrap_err().code, "CONSENT_REQUIRED"));
        let manifest = dir.join("manifest.json");
        std::fs::write(&manifest, r#"{"latest": "0.10.2", "released": "2026-03-01", "notes": "Fixes."}"#).unwrap();
        let url = format!("file://{}", manifest.display());
        let r = update_check(Some(&url), false, "0.9.7").unwrap();
        assert_eq!(r["update_available"], true);
        assert_eq!(r["latest"], "0.10.2");
        assert_eq!(update_check(Some(&url), false, "0.10.2").unwrap()["update_available"], false);
        assert_eq!(update_check(Some(&url), false, "1.0").unwrap()["update_available"], false);
        std::fs::write(&manifest, "not json").unwrap();
        assert_eq!(update_check(Some(&url), false, "0.1").unwrap_err().code, "UPDATE_CHECK_FORMAT");
        std::fs::write(&manifest, r#"{"latest": "soon"}"#).unwrap();
        assert_eq!(update_check(Some(&url), false, "0.1").unwrap_err().code, "UPDATE_CHECK_FORMAT");
        assert!(update_check(Some("ftp://x/y"), true, "0.1").is_err());
        std::fs::remove_dir_all(&dir).ok();
    }
}
