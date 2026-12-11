// SPDX-License-Identifier: GPL-3.0-or-later
//! Catalog search at the scale of the premium library (CAT-001: 200,000 records).
//!
//! Budget: the 95th percentile of `search` over 40 mixed queries (name words, company words, two-word
//! and no-hit queries, with and without a family) stays under `BUDGET_MS` on a dev-profile build
//! (`cargo test`, unoptimised) on the reference machine. The test is `#[ignore]`d because filling the
//! database takes several seconds; run it with
//!
//! ```text
//! cargo test -p solarcraft-catalog --test scale -- --ignored --nocapture
//! ```
//!
//! Measured on the reference machine (dev profile, so SQLite itself is unoptimised): p95 about
//! 120 ms and worst query about 200 ms at 200,000 records; about 25 ms p95 at 20,000. An optimised
//! build is several times faster; the premium target of 100 ms is for that build. A smaller always-on
//! variant (20,000 records, same budget) guards against a regression to a per-revision table scan.
use rusqlite::{params, Connection};
use std::time::Instant;

const BRANDS: [&str; 20] = ["Solaris", "Helio", "Aurora", "Zenit", "Photon", "Lumen", "Nova", "Terra", "Sunrise", "Meridian", "Equinox", "Solstice", "Corona", "Radiant", "Beam", "Ray", "Flux", "Volt", "Ampere", "Watt"];
const COUNTRIES: [&str; 8] = ["Germany", "Spain", "Italy", "France", "Poland", "Portugal", "Austria", "Netherlands"];
/// Millisecond budget for the p95 search latency of the 200k catalog on a dev-profile build.
const BUDGET_MS: f64 = 150.0;

fn build(path: &std::path::Path, n: usize) {
    solarcraft_catalog::create_empty(path).unwrap();
    let mut db = Connection::open(path).unwrap();
    db.execute("INSERT INTO source(id, kind, file_name, sha256, info_json, imported_unix) VALUES(1,'synthetic','x','0','{}',0)", []).unwrap();
    let tx = db.transaction().unwrap();
    {
        let mut ins = tx.prepare("INSERT INTO entity(family,id,version,name,company_id,country_id,is_available,published_at,dataset,row_number,source_id,raw_json,normalized_json,issues_json,search)
            VALUES('module',?1,?2,?3,?4,?5,1,'2025-01-01','Modules',?6,1,'{}',?7,'[]',?8)").unwrap();
        for i in 0..n {
            let (brand, country) = (BRANDS[i % BRANDS.len()], COUNTRIES[(i / 7) % COUNTRIES.len()]);
            let name = format!("{brand} SX-{} {}W", i, 300 + (i % 40) * 5);
            let norm = format!("{{\"record\":{{\"manufacturer\":\"{brand} Energy\",\"model\":\"{name}\",\"v_mp\":31.0,\"i_mp\":10.0,\"length_m\":1.7,\"width_m\":1.0,\"country\":{{\"name\":\"{country}\"}}}}}}");
            let search = format!("{name} {brand} energy {country}").to_lowercase();
            // Every tenth record has a second revision, as imported catalogs do.
            for v in 1..=(1 + i64::from(i % 10 == 0)) {
                ins.execute(params![format!("id-{i:07}"), v, name, format!("c{}", i % BRANDS.len()), "c", i as i64, norm, search]).unwrap();
            }
        }
    }
    tx.commit().unwrap();
}

fn p95(path: &std::path::Path, queries: &[(Option<&str>, &str)]) -> (f64, f64) {
    // Warm the page cache and statement path once.
    solarcraft_catalog::search(path, Some("module"), "solaris", false, 50).unwrap();
    let mut ms: Vec<f64> = vec![];
    for round in 0..2 {
        for (family, q) in queries {
            let t = Instant::now();
            let hits = solarcraft_catalog::search(path, *family, q, false, 50).unwrap();
            ms.push(t.elapsed().as_secs_f64() * 1000.0);
            if round == 0 && q.contains("sx-1234") { assert!(!hits.is_empty()); }
        }
    }
    ms.sort_by(f64::total_cmp);
    (ms[(ms.len() as f64 * 0.95).ceil() as usize - 1], *ms.last().unwrap())
}

fn queries() -> Vec<(Option<&'static str>, &'static str)> {
    let words = ["solaris", "helio 350w", "sx-1234", "germany", "spain flux", "no such module", "zenit energy italy", "375w", "watt poland", "nova"];
    words.iter().flat_map(|q| [(Some("module"), *q), (None, *q)]).chain(words.iter().flat_map(|q| [(Some("module"), *q), (None, *q)])).collect()
}

#[test]
fn twenty_thousand_records_search_quickly() {
    let path = std::env::temp_dir().join(format!("sc-scale-20k-{}.sqlite", std::process::id()));
    let _ = std::fs::remove_file(&path);
    build(&path, 20_000);
    let (p95, max) = p95(&path, &queries());
    eprintln!("20k records: p95 {p95:.1} ms, max {max:.1} ms");
    assert!(p95 < BUDGET_MS, "p95 {p95:.1} ms");
    std::fs::remove_file(&path).ok();
}

#[test]
#[ignore = "builds a 200,000-record catalog; run with --ignored"]
fn two_hundred_thousand_records_meet_the_search_budget() {
    let path = std::env::temp_dir().join(format!("sc-scale-200k-{}.sqlite", std::process::id()));
    let _ = std::fs::remove_file(&path);
    let t = Instant::now();
    build(&path, 200_000);
    eprintln!("built 200k records in {:.1} s", t.elapsed().as_secs_f64());
    let (p95, max) = p95(&path, &queries());
    eprintln!("200k records: p95 {p95:.1} ms, max {max:.1} ms (budget {BUDGET_MS} ms)");
    assert!(p95 < BUDGET_MS, "p95 {p95:.1} ms exceeds the {BUDGET_MS} ms budget");
    std::fs::remove_file(&path).ok();
}
