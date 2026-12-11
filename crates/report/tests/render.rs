// SPDX-License-Identifier: GPL-3.0-or-later
use solarcraft_model::Project;
use solarcraft_pv::{irradiance as irr, spa};
use solarcraft_report::{build_view, build_view_for, docx, i18n::Lang, pdf, ReportInput, ReportType, WeatherInfo};
use solarcraft_weather::{Hour, Provenance, Weather};

fn fixture() -> (Project, solarcraft_engine::SimResult) { fixture_with(|_| {}) }

fn fixture_with(setup: impl FnOnce(&mut Project)) -> (Project, solarcraft_engine::SimResult) {
    let (lat, lon) = (4.711, -74.072);
    let obs = spa::Observer::new(lat, lon, 2600.0);
    let start = solarcraft_pv::days_from_civil(2025, 1, 1) * 86400;
    let hours = (0..8760).map(|h| {
        let t = start + h * 3600 + 1800;
        let sp = spa::solar_position(t as f64, &obs, 69.0);
        let ghi = irr::clearsky_haurwitz(sp.apparent_zenith) * 0.7;
        let (dni, dhi) = irr::erbs(ghi, sp.apparent_zenith, irr::dni_extra(solarcraft_pv::day_of_year_utc(t as f64) as f64, 1366.1));
        Hour { unix_mid: t, unix_start: None, ghi, dni, dhi, temp_air: 14.0, wind: 2.0, pressure: 75000.0 }
    }).collect();
    let w = Weather { latitude: lat, longitude: lon, elevation: 2600.0, horizon_applied: true, provenance: Provenance { provider: "test".into(), dataset: "synthetic".into(), url: String::new(), retrieved_unix: 0, licence: "Weather data: test".into(), notes: vec![] }, hours };
    let mut p = Project::new("t", "Casa de prueba", lat, lon);
    p.set_by_pointer("/arrays/0/roof", serde_json::json!({"face": {"outline": [[0.0, 0.0], [11.0, 0.0], [8.0, 5.0], [3.0, 5.0]], "obstacles": [[[5.0, 2.0], [5.8, 2.0], [5.8, 2.8], [5.0, 2.8]]]},
        "params": {"module_length": 0.0, "module_width": 0.0, "orientation": "best", "gap_x": 0.02, "gap_y": 0.02, "setback": 0.4, "obstacle_clearance": 0.3, "search_step": 0.05}, "modules": [], "orientation": "best", "inputs_key": ""})).unwrap();
    p.customer.name = "Cliente Ñandú & Hijos <S.A.>".into(); // markup-like characters must print literally
    p.weather = Some(solarcraft_model::WeatherRef { hash: "abc".into(), provider: "test".into(), summary: String::new() });
    setup(&mut p);
    let r = solarcraft_engine::simulate(&p, &w, "abc", None, |_| true).unwrap();
    (p, r)
}

#[test]
fn all_languages_render_pdf_and_docx() {
    let (p, r) = fixture();
    for (lang, title) in [(Lang::En, "Photovoltaic system proposal"), (Lang::Es, "Propuesta de sistema fotovoltaico"), (Lang::De, "Angebot Photovoltaikanlage"), (Lang::PtBr, "Proposta de sistema fotovoltaico")] {
        let input = ReportInput { project: &p, result: &r, weather: WeatherInfo { provider: "PVGIS".into(), dataset: "TMY".into(), licence: "Weather data: test".into(), horizon_applied: true }, lang, date: (2026, 11, 12), designer: "Test".into() };
        let v = build_view(&input);
        assert_eq!(v.title, title);
        let json = serde_json::to_string(&v).unwrap();
        for bad in ["PRV-", "to be confirmed", "outside the inverter MPP voltage window"] {
            assert!(lang == Lang::En && bad.starts_with("outside") || !json.contains(bad), "{lang:?} leaks '{bad}'");
        }
        assert!(v.monthly_svg.contains("font-family=\"'Source Sans 3'"));
        assert_eq!(v.roof_count, 1);
        assert!(v.roof_svgs[0].matches("<rect").count() == p.arrays[0].roof.as_ref().unwrap().modules.len());
        let pdf_bytes = pdf::render(&v, input.date).unwrap_or_else(|e| panic!("{lang:?}: {e}"));
        assert!(pdf_bytes.starts_with(b"%PDF-") && pdf_bytes.len() > 20_000);
        let d = docx::render(&v).unwrap();
        assert!(d.starts_with(b"PK"), "docx must be a zip");
        let text = String::from_utf8_lossy(&d);
        assert!(text.contains("word/document.xml") && text.contains("word/media/"));
    }
}

#[test]
fn customer_text_is_escaped_in_view() {
    let (p, r) = fixture();
    let input = ReportInput { project: &p, result: &r, weather: WeatherInfo { provider: "x".into(), dataset: "y".into(), licence: "z".into(), horizon_applied: false }, lang: Lang::Es, date: (2026, 1, 2), designer: String::new() };
    let v = build_view(&input);
    assert_eq!(v.customer.name, "Cliente Ñandú & Hijos <S.A.>");
    assert_eq!(v.date, "02/01/2026");
    assert!(pdf::render(&v, input.date).is_ok());
}

#[test]
fn each_report_uses_distinct_sections_in_both_formats() {
    let (p, r) = fixture();
    let input = ReportInput { project: &p, result: &r, weather: WeatherInfo { provider: "test".into(), dataset: "synthetic".into(), licence: "fixture".into(), horizon_applied: false }, lang: Lang::En, date: (2026, 1, 2), designer: String::new() };
    let mut section_counts = vec![];
    for kind in [ReportType::CustomerShort, ReportType::CustomerExtended, ReportType::SystemPlanner] {
        let v = build_view_for(&input, kind);
        assert_eq!(v.report_type, kind);
        assert!(v.contents.iter().any(|s| s.id == "production"));
        assert_eq!(v.contents.iter().any(|s| s.id == "monthly_results"), kind != ReportType::CustomerShort);
        assert_eq!(v.contents.iter().any(|s| s.id == "datasheets"), kind == ReportType::SystemPlanner);
        for planner in ["balance_sankey", "connection_plan"] {
            assert_eq!(v.contents.iter().any(|s| s.id == planner), kind == ReportType::SystemPlanner);
        }
        for extended in ["monthly_grid", "monthly_performance", "energy_account", "financial_projection"] {
            assert_eq!(v.contents.iter().any(|s| s.id == extended), kind != ReportType::CustomerShort);
        }
        section_counts.push(v.contents.len());
        assert!(pdf::render(&v, input.date).unwrap().starts_with(b"%PDF-"));
        assert!(docx::render(&v).unwrap().starts_with(b"PK"));
    }
    assert!(section_counts.windows(2).all(|pair| pair[0] < pair[1]));
}

fn input<'a>(p: &'a Project, r: &'a solarcraft_engine::SimResult, lang: Lang) -> ReportInput<'a> {
    ReportInput { project: p, result: r, weather: WeatherInfo { provider: "test".into(), dataset: "synthetic".into(), licence: "fixture".into(), horizon_applied: false }, lang, date: (2026, 1, 2), designer: String::new() }
}

#[test]
fn environmental_section_uses_the_emission_factor_in_every_profile_and_language() {
    let (mut p, r) = fixture();
    p.report.grid_co2_g_per_kwh = 250.0;
    let env = solarcraft_report::environment::compute(&p, &r);
    assert_eq!(env.grid_co2_g_per_kwh, 250.0);
    assert!((env.avoided_kg_per_year - env.pv_energy_kwh * 0.25).abs() < 1e-9);
    assert!(env.lifetime_years == 20 && env.avoided_kg_lifetime < env.avoided_kg_per_year * 20.0 && env.avoided_kg_lifetime > env.avoided_kg_per_year * 18.0);
    assert!((env.used_on_site_kwh + env.exported_kwh - env.pv_energy_kwh).abs() < 1e-9);
    for (lang, title, per_year) in [(Lang::En, "Environmental benefit", "CO2 avoided per year"), (Lang::Es, "Beneficio ambiental", "CO2 evitado por año"),
        (Lang::De, "Umweltnutzen", "Vermiedenes CO2 pro Jahr"), (Lang::PtBr, "Benefício ambiental", "CO2 evitado por ano")] {
        for kind in [ReportType::CustomerShort, ReportType::CustomerExtended, ReportType::SystemPlanner] {
            let v = build_view_for(&input(&p, &r, lang), kind);
            let section = v.contents.iter().find(|s| s.id == "environment").unwrap();
            assert_eq!(section.title, title);
            let text = serde_json::to_string(section).unwrap();
            assert!(text.contains(per_year) && text.contains("250 g CO2/kWh"), "{lang:?} {kind:?}: {text}");
            assert!(pdf::render(&v, (2026, 1, 2)).unwrap().starts_with(b"%PDF-"));
        }
    }
    // Without equivalents, no car or tree rows.
    p.report.show_co2_equivalents = false;
    let v = build_view_for(&input(&p, &r, Lang::En), ReportType::CustomerShort);
    assert!(!serde_json::to_string(v.contents.iter().find(|s| s.id == "environment").unwrap()).unwrap().contains("car distance"));
}

#[test]
fn carpet_plot_and_daily_balance_belong_to_the_extended_and_planner_reports() {
    let (mut p, r) = fixture();
    p.report.heatmap_channels = vec!["pv_ac".into(), "poa_w_m2".into(), "not_a_channel".into()];
    for (kind, expected) in [(ReportType::CustomerShort, false), (ReportType::CustomerExtended, true), (ReportType::SystemPlanner, true)] {
        let v = build_view_for(&input(&p, &r, Lang::De), kind);
        assert_eq!(v.contents.iter().any(|s| s.id == "carpet_plots"), expected);
        assert_eq!(v.contents.iter().any(|s| s.id == "daily_balance"), expected);
        if expected {
            let carpet = v.contents.iter().find(|s| s.id == "carpet_plots").unwrap();
            let figures = carpet.blocks.iter().filter(|b| matches!(b, solarcraft_report::ContentBlock::Figure { .. })).count();
            assert_eq!(figures, 2, "unknown channels are skipped");
            assert!(serde_json::to_string(carpet).unwrap().contains("PV-AC-Energie"));
            assert!(docx::render(&v).unwrap().starts_with(b"PK"));
        }
    }
    // The chart stays small: equal neighbouring colours are merged.
    let grid: Vec<[f64; 24]> = (0..365).map(|d| std::array::from_fn(|h| if (7..17).contains(&h) { 1.0 + (d % 7) as f64 } else { 0.0 })).collect();
    let svg = solarcraft_report::charts::heatmap(&grid, "kWh", solarcraft_report::i18n::month_abbr(Lang::En), Lang::En);
    assert!(svg.starts_with("<svg") && svg.ends_with("</svg>") && svg.matches("<rect").count() < 5000, "{}", svg.matches("<rect").count());
    // Quiet channels (all zero) still draw a valid chart.
    let flat = solarcraft_report::charts::heatmap(&vec![[0.0; 24]; 365], "kWh", solarcraft_report::i18n::month_abbr(Lang::En), Lang::En);
    assert!(flat.contains("<rect"));
}

#[test]
fn attached_pictures_print_in_extended_and_planner_reports_only() {
    let (p, r) = fixture();
    // 1×1 PNG.
    let png: &[u8] = &[0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0, 0, 0, 0x0D, 0x49, 0x48, 0x44, 0x52, 0, 0, 0, 1, 0, 0, 0, 1, 8, 6, 0, 0, 0, 0x1F, 0x15, 0xC4, 0x89,
        0, 0, 0, 0x0D, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9C, 0x63, 0xF8, 0xCF, 0xC0, 0xF0, 0x1F, 0, 0x05, 0, 0x01, 0xFF, 0x89, 0x99, 0x3D, 0x1D, 0, 0, 0, 0, 0x49, 0x45, 0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82];
    for (lang, title) in [(Lang::En, "Pictures"), (Lang::Es, "Imágenes"), (Lang::De, "Bilder"), (Lang::PtBr, "Imagens")] {
        for kind in [ReportType::CustomerShort, ReportType::CustomerExtended, ReportType::SystemPlanner] {
            let mut v = build_view_for(&input(&p, &r, lang), kind);
            v.add_picture("Entrance <north> & garden".into(), solarcraft_report::picture_svg("image/png", png, 1, 1));
            v.add_picture("Second".into(), solarcraft_report::picture_svg("image/png", png, 1, 1));
            let section = v.contents.iter().find(|s| s.id == "pictures");
            if kind == ReportType::CustomerShort { assert!(section.is_none()); continue; }
            let section = section.unwrap();
            assert_eq!(section.title, title);
            assert_eq!(section.blocks.len(), 2);
            let last_ids: Vec<_> = v.contents.iter().rev().take(2).map(|s| s.id).collect();
            assert!(last_ids.contains(&"run"), "pictures come before the calculation record: {last_ids:?}");
            assert!(pdf::render(&v, (2026, 1, 2)).unwrap().starts_with(b"%PDF-"));
            assert!(docx::render(&v).unwrap().starts_with(b"PK"));
        }
    }
}

fn inp_for<'a>(p: &'a Project, r: &'a solarcraft_engine::SimResult, lang: Lang) -> ReportInput<'a> {
    ReportInput { project: p, result: r, weather: WeatherInfo { provider: "PVGIS".into(), dataset: "TMY".into(), licence: "Weather data: test".into(), horizon_applied: true }, lang, date: (2026, 11, 12), designer: "Test".into() }
}

#[test]
fn new_languages_render_every_profile() {
    let (p, r) = fixture();
    for lang in [Lang::Fr, Lang::It, Lang::Pl, Lang::Cs, Lang::Tr] {
        for ty in [ReportType::CustomerShort, ReportType::CustomerExtended, ReportType::SystemPlanner, ReportType::Presentation] {
            let v = build_view_for(&inp_for(&p, &r, lang), ty);
            assert_ne!(v.title, build_view_for(&inp_for(&p, &r, Lang::En), ty).title, "{lang:?} title is English");
            let pdf_bytes = pdf::render(&v, (2026, 11, 12)).unwrap_or_else(|e| panic!("{lang:?} {ty:?}: {e}"));
            assert!(pdf_bytes.starts_with(b"%PDF-"));
            assert!(docx::render(&v).unwrap().starts_with(b"PK"));
        }
    }
}

#[test]
fn presentation_profile_has_slides_and_renders_in_every_language() {
    let (p, r) = fixture();
    let v = build_view_for(&inp_for(&p, &r, Lang::En), ReportType::Presentation);
    let ids: Vec<&str> = v.contents.iter().map(|s| s.id).collect();
    for want in ["cover", "glance", "yield", "environment", "layout", "next_steps"] { assert!(ids.contains(&want), "missing slide {want}: {ids:?}"); }
    for lang in Lang::ALL {
        let v = build_view_for(&inp_for(&p, &r, lang), ReportType::Presentation);
        let pdf_bytes = pdf::render(&v, (2026, 11, 12)).unwrap_or_else(|e| panic!("{lang:?}: {e}"));
        assert!(pdf_bytes.starts_with(b"%PDF-") && pdf_bytes.len() > 10_000);
        let d = docx::render(&v).unwrap();
        let text = String::from_utf8_lossy(&d);
        assert!(text.contains("word/document.xml"));
    }
}

#[test]
fn existing_profiles_are_unchanged_without_template_or_units() {
    let (p, r) = fixture();
    // The default (no unit system, no template) and an explicit metric setting print identically,
    // and carry no branding data.
    let mut metric = p.clone();
    metric.report.unit_system = Some(solarcraft_model::report::UnitSystem::Metric);
    for lang in [Lang::En, Lang::Es, Lang::De, Lang::PtBr] {
        for ty in [ReportType::CustomerShort, ReportType::CustomerExtended, ReportType::SystemPlanner] {
            let a = serde_json::to_value(build_view_for(&inp_for(&p, &r, lang), ty)).unwrap();
            let b = serde_json::to_value(build_view_for(&inp_for(&metric, &r, lang), ty)).unwrap();
            assert_eq!(a, b, "{lang:?} {ty:?}");
            assert!(a.get("brand").is_none());
        }
    }
    let mut imperial = p.clone();
    imperial.report.unit_system = Some(solarcraft_model::report::UnitSystem::Imperial);
    let a = serde_json::to_value(build_view_for(&inp_for(&p, &r, Lang::En), ReportType::SystemPlanner)).unwrap();
    let b = serde_json::to_value(build_view_for(&inp_for(&imperial, &r, Lang::En), ReportType::SystemPlanner)).unwrap();
    assert_ne!(a, b);
    let b = b.to_string();
    assert!(b.contains("AWG") || b.contains("kcmil") || b.contains(" ft"), "imperial units are not printed");
}

#[test]
fn template_applies_to_every_profile() {
    let (p, r) = fixture();
    let t = solarcraft_model::report::ReportTemplate {
        name: "Acme".into(), company_name: "Acme Solar".into(), footer_text: "Acme only".into(),
        primary_color: Some("#aa2200".into()), accent_color: Some("#0033aa".into()),
        default_sections: [("customer_extended".to_string(), vec!["production".to_string()])].into(),
        section_names: [("production".to_string(), "Overview".to_string())].into(),
        ..Default::default()
    };
    for ty in [ReportType::CustomerShort, ReportType::CustomerExtended, ReportType::SystemPlanner, ReportType::Presentation] {
        let mut v = build_view_for(&inp_for(&p, &r, Lang::En), ty);
        v.apply_template(&t).unwrap();
        assert_eq!(v.brand.as_ref().unwrap().company_name, "Acme Solar");
        assert!(v.footer.starts_with("Acme only"));
        assert!(!serde_json::to_string(&v).unwrap().contains("#0f5c63"), "{ty:?} keeps the default colour");
        assert!(pdf::render(&v, (2026, 11, 12)).unwrap().starts_with(b"%PDF-"), "{ty:?}");
        assert!(docx::render(&v).unwrap().starts_with(b"PK"));
        if ty == ReportType::CustomerExtended {
            assert_eq!(v.contents.len(), 1);
            assert_eq!(v.contents[0].title, "Overview");
        }
    }
}

#[test]
fn template_reorders_sections_per_profile_without_losing_any() {
    let (p, r) = fixture();
    let plain = build_view_for(&inp_for(&p, &r, Lang::En), ReportType::CustomerExtended);
    let ids: Vec<&str> = plain.contents.iter().map(|s| s.id).collect();
    assert!(ids.len() >= 3, "{ids:?}");
    let (first, last) = (ids[0], *ids.last().unwrap());
    // Move the last section to the front and the first to second place; an unknown id is ignored.
    let t = solarcraft_model::report::ReportTemplate {
        name: "Order".into(),
        section_order: [("customer_extended".to_string(), vec![last.to_string(), "no_such_section".to_string(), first.to_string()])].into(),
        ..Default::default()
    };
    let mut v = build_view_for(&inp_for(&p, &r, Lang::En), ReportType::CustomerExtended);
    v.apply_template(&t).unwrap();
    let after: Vec<&str> = v.contents.iter().map(|s| s.id).collect();
    assert_eq!(&after[..2], &[last, first]);
    let mut a = after.clone(); a.sort_unstable();
    let mut b = ids.clone(); b.sort_unstable();
    assert_eq!(a, b, "reordering never drops or adds a section");
    assert_eq!(&after[2..], &ids[1..ids.len() - 1], "the other sections keep their built-in order");
    assert!(pdf::render(&v, (2026, 11, 12)).unwrap().starts_with(b"%PDF-") && docx::render(&v).unwrap().starts_with(b"PK"));
    // Another profile is untouched; a template without an order changes nothing.
    let mut short = build_view_for(&inp_for(&p, &r, Lang::En), ReportType::CustomerShort);
    let before: Vec<&str> = short.contents.iter().map(|s| s.id).collect();
    short.apply_template(&t).unwrap();
    assert_eq!(short.contents.iter().map(|s| s.id).collect::<Vec<_>>(), before);
    // Duplicates are refused.
    let dup = solarcraft_model::report::ReportTemplate { name: "Dup".into(), section_order: [("customer_short".to_string(), vec!["a".to_string(), "a".to_string()])].into(), ..Default::default() };
    assert!(dup.validate().is_err());
    // The setting round trips through JSON and is omitted when empty.
    assert_eq!(serde_json::from_str::<solarcraft_model::report::ReportTemplate>(&serde_json::to_string(&t).unwrap()).unwrap(), t);
    assert!(!serde_json::to_string(&solarcraft_model::report::ReportTemplate { name: "x".into(), ..Default::default() }).unwrap().contains("section_order"));
}

#[test]
fn planner_gets_single_line_and_protection_schematic_only_with_the_data() {
    use solarcraft_model::cable::{Circuit, Kind, Metal};
    let (p, r) = fixture();
    let sections = |p: &Project, lang: Lang| -> Vec<&'static str> { build_view_for(&inp_for(p, &r, lang), ReportType::SystemPlanner).contents.iter().map(|s| s.id).collect() };
    let base = sections(&p, Lang::En);
    for id in ["single_line", "protection_schematic", "dimensioned_sheet"] { assert!(!base.contains(&id), "{id} appears without data"); }
    let mut q = p.clone();
    q.cable_plan = vec![
        Circuit { label: "String 1 DC".into(), kind: Kind::DcString, metal: Metal::Copper, length_m: 30.0, extra_m: 2.0, area_mm2: 4.0, temperature_c: 60.0, voltage_v: 600.0, current_a: 10.0, circuits: 1, target_drop_pct: 1.5,
            source_route: None, ampacity_a: Some(40.0), derating: 0.8, candidates: vec![], binding: None, sizing_factor: 1.0, protection_a: Some(20.0), design_current_a: None, code_protection: None, local_rule: None },
        Circuit { label: "AC feeder".into(), kind: Kind::AcSingle, metal: Metal::Copper, length_m: 12.0, extra_m: 0.0, area_mm2: 6.0, temperature_c: 40.0, voltage_v: 230.0, current_a: 22.0, circuits: 1, target_drop_pct: 1.0,
            source_route: None, ampacity_a: Some(44.0), derating: 0.9, candidates: vec![], binding: None, sizing_factor: 1.0, protection_a: Some(32.0), design_current_a: None, code_protection: None, local_rule: None },
    ];
    for lang in [Lang::En, Lang::De, Lang::Fr] {
        let v = build_view_for(&inp_for(&q, &r, lang), ReportType::SystemPlanner);
        let ids: Vec<_> = v.contents.iter().map(|s| s.id).collect();
        assert!(ids.contains(&"single_line") && ids.contains(&"protection_schematic"), "{lang:?} {ids:?}");
        let json = serde_json::to_string(&v).unwrap();
        assert!(json.contains("String 1 DC") && json.contains("AC feeder"));
        let pdf_bytes = pdf::render(&v, (2026, 11, 12)).unwrap_or_else(|e| panic!("{lang:?}: {e}"));
        assert!(pdf_bytes.starts_with(b"%PDF-"));
    }
    // Customer reports are not changed by the planner pages.
    assert!(sections(&q, Lang::En).len() > base.len());
    let short: Vec<_> = build_view_for(&inp_for(&q, &r, Lang::En), ReportType::CustomerShort).contents.iter().map(|s| s.id).collect();
    assert!(!short.contains(&"single_line"));
    // The saved diagram wins over the generated one and is edited by position and label.
    let mut sl = solarcraft_model::single_line::generate(&q);
    assert!(sl.nodes.iter().any(|n| n.kind == solarcraft_model::single_line::NodeKind::Inverter) && sl.nodes.iter().any(|n| n.id == "grid"));
    sl.nodes[0].label = "Dachfeld Süd & <Ost>".into();
    let svg = solarcraft_report::single_line_svg(&sl, Lang::En);
    assert!(svg.contains("Dachfeld Süd &amp; &lt;Ost&gt;") && svg.contains("Grid connection") && svg.contains("<circle"));
    assert!(solarcraft_report::single_line_svg(&sl, Lang::De).contains("Netzanschlusspunkt"));
    q.single_line = Some(sl);
    assert!(sections(&q, Lang::En).contains(&"single_line"));
    let mut only_sl = p.clone();
    only_sl.single_line = q.single_line.clone();
    assert!(sections(&only_sl, Lang::En).contains(&"single_line"));
}

fn full_plant(p: &mut Project) {
    use solarcraft_model::equipment::{BatteryInverterSpec, BatterySpec};
    use solarcraft_model::plant::{BatteryModel, Coupling, EnergyUse, GridService, LoadProfile, Storage, SyntheticProfile};
    let battery = BatterySpec::generic_lfp(8.0);
    let id = battery.id.clone();
    p.library.batteries.push(battery);
    let mut inverter = BatteryInverterSpec::generic(4.0);
    inverter.id = "ac".into();
    p.library.battery_inverters.push(inverter);
    p.storage = Some(Storage {
        battery_id: id, units: 1, coupling: Coupling::AcCoupled { battery_inverter_id: "ac".into() }, model: BatteryModel::Simple,
        soc_min_pct: 5.0, soc_max_pct: 100.0, initial_soc_pct: 50.0, backup_reserve_pct: 0.0, grid_services_pct: 0.0,
        charge_priority: vec![EnergyUse::Backup, EnergyUse::SelfConsumption, EnergyUse::GridServices],
        grid_charge_backup: false, grid_service: GridService::None, outages: vec![], generator_id: None,
        timed_charge: None, timed_discharge: None, strategy: Default::default(),
    });
    p.loads.profile = LoadProfile::Synthetic { profile: SyntheticProfile::Residential };
    p.loads.annual_kwh = 4200.0;
    p.ev = Some(solarcraft_model::demand::Ev { daily_kwh: 8.0, charger_kw: 7.4, efficiency: 0.9, arrival_hour: 18, departure_hour: 7, strategy: Default::default() });
    p.heating = Some(solarcraft_model::demand::Heating { setpoint_c: 20.0, heat_loss_kw_per_k: 0.25, thermal_kw: 5.0, cutoff_c: -10.0, cop_at_0c: 3.0, cop_at_10c: 4.0, resistance_backup_kw: 2.0 });
}

fn short_text(p: &Project, r: &solarcraft_engine::SimResult, lang: Lang) -> (solarcraft_report::View, String) {
    let v = build_view_for(&input(p, r, lang), ReportType::CustomerShort);
    let json = serde_json::to_string(&v.contents).unwrap();
    (v, json)
}

#[test]
fn short_report_closes_the_ten_node_gaps_in_both_formats() {
    let (p, r) = fixture_with(full_plant);
    assert!(r.ev.is_some() && r.heating.is_some() && r.balance.batt_charge_kwh > 0.0);
    let (v, json) = short_text(&p, &r, Lang::En);
    let ids: Vec<_> = v.contents.iter().map(|s| s.id).collect();
    for id in ["production", "pv_use", "equipment", "energy_balance", "battery", "energy_flow", "environment"] { assert!(ids.contains(&id), "{id} missing: {ids:?}"); }
    let labels: Vec<_> = v.kpis.iter().map(|k| k.label.as_str()).collect();
    for kpi in ["System size", "Specific yield", "Annual energy", "Self-consumption", "Autarky", "Avoided CO2"] { assert!(labels.contains(&kpi), "{kpi} missing: {labels:?}"); }
    let equipment = serde_json::to_string(v.contents.iter().find(|s| s.id == "equipment").unwrap()).unwrap();
    for row in ["EV charger", "Heat pump", "Heating element"] { assert!(equipment.contains(row), "{row} missing: {equipment}"); }
    let battery = v.contents.iter().find(|s| s.id == "battery").unwrap();
    assert!(serde_json::to_string(battery).unwrap().contains("Monthly battery charge and discharge"));
    let pv_use = serde_json::to_string(v.contents.iter().find(|s| s.id == "pv_use").unwrap()).unwrap();
    assert!(pv_use.contains("Self-consumption") && pv_use.contains("Grid feed-in") && pv_use.contains("Monthly PV energy use"));
    let flow = serde_json::to_string(v.contents.iter().find(|s| s.id == "energy_flow").unwrap()).unwrap();
    for node in ["PV generation", "Battery discharge", "Grid import", "Electric vehicles", "Heat pump", "Battery charge"] { assert!(flow.contains(node), "{node} missing: {flow}"); }
    assert!(json.contains("figure-"));
    // The flow figure carries the sources and uses as SVG text.
    let svg = solarcraft_report::charts::plant_flow(&[("PV <a>".into(), 1500.0), ("Grid".into(), 400.0)], &[("Load".into(), 1200.0), ("Export".into(), 700.0)],
        &[(0, 0, 800.0), (0, 1, 700.0), (1, 0, 400.0), (1, 1, 0.1)], Lang::En);
    assert!(svg.contains("PV &lt;a&gt;") && svg.contains("1,500 kWh") && svg.contains(">800<") && svg.contains(">400<") && !svg.contains(">0<"));
    assert_eq!(svg.matches("<path").count(), 3);
    assert!(pdf::render(&v, (2026, 1, 2)).unwrap().starts_with(b"%PDF-"));
    assert!(docx::render(&v).unwrap().starts_with(b"PK"));
    // Extended and planner reports do not get the Short-only sections.
    for kind in [ReportType::CustomerExtended, ReportType::SystemPlanner] {
        let other = build_view_for(&input(&p, &r, Lang::En), kind);
        assert!(!other.contents.iter().any(|s| matches!(s.id, "pv_use" | "energy_flow")));
    }
}

#[test]
fn short_report_extras_are_omitted_for_a_plain_pv_project() {
    let (p, r) = fixture();
    let (v, json) = short_text(&p, &r, Lang::En);
    let ids: Vec<_> = v.contents.iter().map(|s| s.id).collect();
    assert!(ids.contains(&"pv_use") && !ids.contains(&"energy_flow") && !ids.contains(&"battery"), "{ids:?}");
    for text in ["EV charger", "Heat pump", "Heating element", "Heat storage tank", "Power optimizer", "Mounting system", "Monthly battery"] { assert!(!json.contains(text), "{text} appears in a plain PV project"); }
    let labels: Vec<_> = v.kpis.iter().map(|k| k.label.as_str()).collect();
    assert!(!labels.contains(&"Self-consumption") && !labels.contains(&"Autarky") && labels.contains(&"Avoided CO2"), "{labels:?}");
    assert!(pdf::render(&v, (2026, 1, 2)).unwrap().starts_with(b"%PDF-") && docx::render(&v).unwrap().starts_with(b"PK"));
}

#[test]
fn short_report_extras_are_translated_in_every_language() {
    let (p, r) = fixture_with(full_plant);
    let english = short_text(&p, &r, Lang::En).1;
    for lang in Lang::ALL.into_iter().filter(|l| *l != Lang::En) {
        let (v, json) = short_text(&p, &r, lang);
        for phrase in ["PV energy use", "Plant energy flow", "Grid feed-in", "Heat storage tank", "Monthly PV energy use", "EV charger", "Heat pump"] {
            if english.contains(phrase) { assert!(!json.contains(phrase), "{lang:?} still prints {phrase}"); }
        }
        assert!(!v.kpis.iter().any(|k| k.label == "Autarky" || k.label == "Avoided CO2"), "{lang:?} KPI labels are English");
        assert!(pdf::render(&v, (2026, 1, 2)).unwrap().starts_with(b"%PDF-") && docx::render(&v).unwrap().starts_with(b"PK"));
    }
}
