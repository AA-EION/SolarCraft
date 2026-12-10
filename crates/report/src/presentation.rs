// SPDX-License-Identifier: GPL-3.0-or-later
//! The customer presentation profile (RPT-004): one slide per section, built from the same
//! figures, tables and numbers as the other profiles. Rendered landscape by the PDF template
//! `presentation.typ` and by the DOCX writer (one landscape page per section).
use crate::profiles::{equipment_summary, mass, ContentBlock, ContentSection};
use crate::{charts, tr, Kpi, ReportInput, View};

fn kpi(label: impl Into<String>, value: impl Into<String>, unit: &str) -> Kpi { Kpi { label: label.into(), value: value.into(), unit: unit.into() } }

pub(crate) fn compose(view: &mut View, input: &ReportInput) {
    let l = input.lang;
    let p = input.project;
    let r = input.result;
    let n = |v: f64, d: usize| l.num(v, d);
    view.title = tr(l, "Solar system presentation", "Presentación del sistema solar", "Präsentation Ihrer Solaranlage", "Apresentação do sistema solar");

    // 1. Cover.
    let mut cover = ContentSection::new("cover", view.title.clone());
    cover.text(view.project_name.clone());
    cover.text(format!("{}: {}{}", view.s["prepared_for"], view.customer.name, if view.customer.address.is_empty() { String::new() } else { format!(" — {}", view.customer.address) }));
    cover.text(format!("{}: {} · {}", view.s["date"], view.date, view.designer).trim_end_matches(" · ").to_string());
    cover.blocks.push(ContentBlock::Kpis { items: view.kpis.clone() });
    view.contents.push(cover);

    // 2. System at a glance: the component table of the other profiles.
    let mut glance = equipment_summary(input);
    glance.id = "glance";
    glance.title = tr(l, "Your system at a glance", "Su sistema de un vistazo", "Ihre Anlage im Überblick", "Seu sistema em resumo");
    glance.blocks.insert(0, ContentBlock::Kpis { items: view.kpis.clone() });
    view.contents.push(glance);

    // 3. Yield and self-sufficiency.
    let mut yield_slide = ContentSection::new("yield", tr(l, "Yield and self-sufficiency", "Producción y autosuficiencia", "Ertrag und Autarkie", "Produção e autossuficiência"));
    let chart_title = if p.workflow.system.islanded() { tr(l, "Monthly PV energy at the AC bus", "Energía FV mensual en el bus CA", "Monatliche PV-Energie am AC-Inselnetz", "Energia FV mensal no barramento CA") } else { view.s["monthly_chart"].into() };
    yield_slide.figure(view.monthly_svg.clone(), chart_title, view);
    let b = &r.balance;
    if b.load_kwh > 0.0 {
        yield_slide.blocks.push(ContentBlock::Kpis { items: vec![
            kpi(tr(l, "Self-consumption rate", "Tasa de autoconsumo", "Eigenverbrauchsquote", "Taxa de autoconsumo"), n(b.self_consumption_rate * 100.0, 1), "%"),
            kpi(tr(l, "Autarky (self-sufficiency)", "Autarquía (autosuficiencia)", "Autarkiegrad", "Autossuficiência"), n(b.autarky * 100.0, 1), "%"),
            kpi(tr(l, "PV used directly", "FV usada directamente", "PV-Direktverbrauch", "FV usada diretamente"), n(b.pv_to_load_kwh, 0), "kWh"),
        ] });
        let series = [
            (tr(l, "Direct solar", "Solar directa", "Direkte PV", "Solar direta"), b.pv_to_load_kwh),
            (tr(l, "Battery", "Batería", "Batterie", "Bateria"), b.battery_to_load_kwh),
            (tr(l, "Grid", "Red", "Netz", "Rede"), b.grid_to_load_kwh),
            (tr(l, "Generator", "Generador", "Generator", "Gerador"), b.generator_to_load_kwh),
        ];
        let caption = tr(l, "Sources of customer electricity", "Fuentes de electricidad del cliente", "Quellen des Kundenstroms", "Fontes de eletricidade do cliente");
        yield_slide.figure(charts::load_supply(&series, b.load_kwh, l), caption, view);
    }
    view.contents.push(yield_slide);

    // 4. Savings and payback (only with an economic analysis).
    if let Some(f) = r.finance.as_ref().filter(|f| f.investment > 0.0) {
        let mut savings = ContentSection::new("savings", tr(l, "Savings and payback", "Ahorro y retorno de la inversión", "Ersparnis und Amortisation", "Economia e retorno do investimento"));
        let c = f.currency.as_str();
        let mut items = vec![
            kpi(tr(l, "Investment", "Inversión", "Investition", "Investimento"), l.money(f.investment, 0, c), ""),
            kpi(tr(l, "Annual savings (year 1)", "Ahorro anual (año 1)", "Jährliche Ersparnis (Jahr 1)", "Economia anual (ano 1)"), l.money(f.bill_without.total - f.bill_with.total, 0, c), ""),
        ];
        if let Some(years) = f.payback_years { items.push(kpi(tr(l, "Payback", "Retorno de la inversión", "Amortisation", "Retorno do investimento"), n(years, 1), &tr(l, "years", "años", "Jahre", "anos"))); }
        items.push(kpi(tr(l, "Net present value", "Valor presente neto", "Kapitalwert", "Valor presente líquido"), l.money(f.npv, 0, c), ""));
        savings.blocks.push(ContentBlock::Kpis { items });
        let series: Vec<_> = f.years.iter().map(|y| (y.year, y.cumulative)).collect();
        if !series.is_empty() {
            let caption = tr(l, "Cumulative cash flow", "Flujo de caja acumulado", "Kumulierter Cashflow", "Fluxo de caixa acumulado");
            savings.figure(charts::cash_flow(&series, c, l), caption, view);
        }
        view.contents.push(savings);
    }

    // 5. Environmental impact.
    let e = crate::environment::compute(p, r);
    let mut env = ContentSection::new("environment", tr(l, "Environmental impact", "Impacto ambiental", "Umweltwirkung", "Impacto ambiental"));
    let mut items = vec![
        kpi(tr(l, "CO2 avoided per year", "CO2 evitado por año", "Vermiedenes CO2 pro Jahr", "CO2 evitado por ano"), mass(l, e.avoided_kg_per_year), ""),
        kpi(format!("{} ({} {})", tr(l, "CO2 avoided over the lifetime", "CO2 evitado durante la vida útil", "Vermiedenes CO2 über die Lebensdauer", "CO2 evitado durante a vida útil"), e.lifetime_years, tr(l, "years", "años", "Jahre", "anos")), mass(l, e.avoided_kg_lifetime), ""),
    ];
    if let Some(q) = &e.equivalents {
        items.push(kpi(tr(l, "Equivalent car distance per year", "Distancia equivalente en coche por año", "Entsprechende Autofahrstrecke pro Jahr", "Distância equivalente de carro por ano"), n(q.car_km_per_year, 0), "km"));
        items.push(kpi(tr(l, "Trees absorbing the yearly CO2", "Árboles que absorben el CO2 anual", "Bäume, die das jährliche CO2 aufnehmen", "Árvores que absorvem o CO2 anual"), n(q.trees_equivalent, 0), ""));
    }
    env.blocks.push(ContentBlock::Kpis { items });
    view.contents.push(env);

    // 6. Layout picture: roof plans, else the 3D scene.
    let mut layout = ContentSection::new("layout", tr(l, "Your system layout", "Distribución de su sistema", "Ihre Anlagenbelegung", "Distribuição do seu sistema"));
    for svg in view.roof_svgs.clone() { layout.figure(svg, "", view); }
    if layout.blocks.is_empty() {
        if let Some(scene) = p.scene.as_ref().filter(|scene| !scene.objects.is_empty() || !scene.fields.is_empty()) {
            use solarcraft_scene::view::{render, svg, Camera, ColorBy};
            let title = tr(l, "3D layout", "Diseño 3D", "3D-Layout", "Layout 3D");
            let camera = Camera { width: 900.0, height: 480.0, ..Default::default() };
            layout.figure(svg(&render(scene, &camera, ColorBy::Material, None, None), &title), "", view);
        }
    }
    if !layout.blocks.is_empty() { view.contents.push(layout); }

    // 7. Next steps.
    let mut next = ContentSection::new("next_steps", tr(l, "Next steps", "Próximos pasos", "Nächste Schritte", "Próximos passos"));
    let steps = [
        tr(l, "Site survey and final design confirmation", "Visita técnica y confirmación del diseño final", "Vor-Ort-Termin und Bestätigung der Ausführungsplanung", "Visita técnica e confirmação do projeto final"),
        tr(l, "Offer and contract", "Oferta y contrato", "Angebot und Vertrag", "Proposta e contrato"),
        tr(l, "Permits and grid connection application", "Permisos y solicitud de conexión a la red", "Genehmigungen und Netzanschlussantrag", "Licenças e pedido de conexão à rede"),
        tr(l, "Installation and commissioning", "Instalación y puesta en marcha", "Installation und Inbetriebnahme", "Instalação e comissionamento"),
        tr(l, "Monitoring and service", "Monitoreo y mantenimiento", "Monitoring und Wartung", "Monitoramento e manutenção"),
    ];
    next.table(vec![], steps.iter().enumerate().map(|(i, step)| [format!("{}", i + 1), step.clone()]));
    next.text(view.disclaimer.clone());
    view.contents.push(next);
}
