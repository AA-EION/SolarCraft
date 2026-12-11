// SPDX-License-Identifier: GPL-3.0-or-later
//! Content that only the Short customer report adds (RPT-001): the KPI block, extra component rows,
//! the PV-use chart, the battery chart and the source-resolved plant energy flow. Everything is
//! read from the stored run, and each piece is left out when the project does not have the data.
use crate::{charts, tr, ContentBlock, ContentSection, Kpi, ReportInput, View};
use solarcraft_engine::calendar::local_time;

/// Installed power, specific and annual yield, self-consumption, autarky, avoided CO2 and PR.
pub(crate) fn kpis(view: &mut View, input: &ReportInput) {
    let l = input.lang;
    let (r, b) = (input.result, &input.result.balance);
    let n = |v: f64, d: usize| l.num(v, d);
    let mut items = vec![
        Kpi { label: view.s["kpi_size"].into(), value: n(r.annual.dc_kwp, 2), unit: "kWp".into() },
        Kpi { label: view.s["kpi_yield"].into(), value: n(r.annual.specific_yield_kwh_kwp, 0), unit: "kWh/kWp".into() },
        Kpi { label: view.s["kpi_energy"].into(), value: n(r.annual.ac_kwh, 0), unit: "kWh".into() },
    ];
    if b.load_kwh > 0.0 {
        items.push(Kpi { label: tr(l, "Self-consumption", "Autoconsumo", "Eigenverbrauch", "Autoconsumo"), value: n(b.self_consumption_rate * 100.0, 1), unit: "%".into() });
        items.push(Kpi { label: tr(l, "Autarky", "Autosuficiencia", "Autarkie", "Autossuficiência"), value: n(b.autarky * 100.0, 1), unit: "%".into() });
    }
    let avoided = crate::environment::compute(input.project, r).avoided_kg_per_year;
    if avoided > 0.0 {
        let (value, unit) = if avoided >= 10_000.0 { (n(avoided / 1000.0, 1), "t") } else { (n(avoided, 0), "kg") };
        items.push(Kpi { label: tr(l, "Avoided CO2", "CO2 evitado", "Vermiedenes CO2", "CO2 evitado"), value, unit: unit.into() });
    }
    items.push(Kpi { label: view.s["kpi_pr"].into(), value: n(r.annual.performance_ratio * 100.0, 1), unit: "%".into() });
    view.kpis = items;
}

/// Optimizer, mounting, EV charging and thermal equipment rows appended to the components table.
pub(crate) fn components(section: &mut ContentSection, input: &ReportInput) {
    let (p, l) = (input.project, input.lang);
    let n = |v: f64, d: usize| l.num(v, d);
    let mut rows: Vec<Vec<String>> = vec![];
    let bom = solarcraft_model::bom::bill_of_materials(&solarcraft_model::workflow::Workflow::active(p));
    for line in &bom.lines {
        let kind = match line.category {
            "optimizer" => tr(l, "Power optimizer", "Optimizador de potencia", "Leistungsoptimierer", "Otimizador de potência"),
            "mounting" => tr(l, "Mounting system", "Sistema de montaje", "Montagesystem", "Sistema de montagem"),
            _ => continue,
        };
        let model = if line.manufacturer.is_empty() { line.model.clone() } else { format!("{} {}", line.manufacturer, line.model) };
        rows.push(vec![kind, model, n(line.quantity, 0)]);
    }
    let ev_charger = tr(l, "EV charger", "Cargador de VE", "Ladestation für E-Fahrzeuge", "Carregador de VE");
    if let Some(fleet) = &p.fleet {
        rows.push(vec![ev_charger, format!("{} kW", n(fleet.site_charge_kw, 1)), "1".into()]);
        for group in &fleet.groups {
            rows.push(vec![tr(l, "Electric vehicles", "Vehículos eléctricos", "Elektrofahrzeuge", "Veículos elétricos"),
                format!("{} · {} kWh", group.name, n(group.battery_kwh, 0)), group.vehicles.to_string()]);
        }
    } else if let Some(ev) = &p.ev {
        rows.push(vec![ev_charger, format!("{} kW", n(ev.charger_kw, 1)), "1".into()]);
    }
    if let Some(heating) = &p.heating {
        rows.push(vec![tr(l, "Heat pump", "Bomba de calor", "Wärmepumpe", "Bomba de calor"),
            format!("{} kW · COP {} / {}", n(heating.thermal_kw, 1), n(heating.cop_at_0c, 1), n(heating.cop_at_10c, 1)), "1".into()]);
        if heating.resistance_backup_kw > 0.0 {
            rows.push(vec![tr(l, "Heating element", "Resistencia eléctrica", "Heizstab", "Resistência elétrica"), format!("{} kW", n(heating.resistance_backup_kw, 1)), "1".into()]);
        }
    }
    if let Some(store) = &p.heat_store {
        rows.push(vec![tr(l, "Heat storage tank", "Depósito de almacenamiento térmico", "Wärmespeicher", "Reservatório térmico"), format!("{} kWh", n(store.capacity_kwh, 0)), "1".into()]);
    }
    if rows.is_empty() { return; }
    for block in &mut section.blocks {
        if let ContentBlock::Table { rows: existing, .. } = block { existing.extend(rows); return; }
    }
    section.table(vec![tr(l, "Equipment", "Equipo", "Gerät", "Equipamento"), tr(l, "Model", "Modelo", "Modell", "Modelo"), tr(l, "Quantity", "Cantidad", "Anzahl", "Quantidade")], rows);
}

/// Monthly kWh sums of hourly Wh series combined by `f(hour index) -> Wh`.
fn monthly(input: &ReportInput, f: impl Fn(usize) -> f64) -> [f64; 12] {
    let mut out = [0.0; 12];
    for (i, &hour) in input.result.local_hour.iter().enumerate() {
        out[local_time(hour).month as usize - 1] += f(i) / 1000.0;
    }
    out
}

fn at(series: &[f32], i: usize) -> f64 { f64::from(series.get(i).copied().unwrap_or_default()) }

/// Monthly PV energy split into self-consumption, battery charging, grid feed-in and curtailment.
pub(crate) fn pv_use(view: &mut View, input: &ReportInput) -> Option<ContentSection> {
    let (l, f) = (input.lang, &input.result.flows);
    let names = crate::i18n::month_abbr(l);
    let direct = monthly(input, |i| at(&f.pv_to_load, i));
    let stored = monthly(input, |i| (at(&f.batt_charge, i) - at(&f.batt_charge_grid, i) - at(&f.generator_charge, i)).max(0.0));
    let fed = monthly(input, |i| (at(&f.export, i) - at(&f.batt_to_grid, i) - at(&f.ev_to_grid, i)).max(0.0));
    let curtailed = monthly(input, |i| at(&f.curtailed, i));
    let series = vec![
        (tr(l, "Self-consumption", "Autoconsumo", "Eigenverbrauch", "Autoconsumo"), direct),
        (tr(l, "Battery charge", "Carga de la batería", "Batterieladung", "Carga da bateria"), stored),
        (tr(l, "Grid feed-in", "Inyección a la red", "Netzeinspeisung", "Injeção na rede"), fed),
        (tr(l, "Curtailment", "Recorte", "Abregelung", "Corte"), curtailed),
    ];
    let totals: Vec<f64> = series.iter().map(|(_, v)| v.iter().sum()).collect();
    let all: f64 = totals.iter().sum();
    if all <= 0.0 { return None; }
    let mut section = ContentSection::new("pv_use", tr(l, "PV energy use", "Uso de la energía FV", "Verwendung der PV-Energie", "Uso da energia FV"));
    section.table(vec![tr(l, "Use", "Uso", "Verwendung", "Uso"), "kWh".into(), tr(l, "Share", "Proporción", "Anteil", "Parcela")],
        series.iter().zip(&totals).filter(|(_, t)| **t > 0.0).map(|((label, _), t)| vec![label.clone(), l.num(*t, 0), format!("{} %", l.num(100.0 * t / all, 1))]));
    section.figure(charts::stacked_months(&series, names, "kWh", l),
        tr(l, "Monthly PV energy use", "Uso mensual de la energía FV", "Monatliche Verwendung der PV-Energie", "Uso mensal da energia FV"), view);
    Some(section)
}

/// Monthly battery charge and discharge, added to the battery section when the project stores energy.
pub(crate) fn battery_chart(section: &mut ContentSection, view: &mut View, input: &ReportInput) {
    if input.project.storage.is_none() { return; }
    let (l, f) = (input.lang, &input.result.flows);
    let names = crate::i18n::month_abbr(l);
    let line = |label: String, values: [f64; 12]| (label, values.iter().enumerate().map(|(i, v)| (i as u32 + 1, *v)).collect::<Vec<_>>());
    let charge = monthly(input, |i| at(&f.batt_charge, i));
    let discharge = monthly(input, |i| at(&f.batt_discharge, i));
    if charge.iter().chain(&discharge).sum::<f64>() <= 0.0 { return; }
    let ticks: Vec<_> = names.iter().enumerate().map(|(i, name)| (i as u32 + 1, *name)).collect();
    let series = [
        line(tr(l, "Battery charge", "Carga de la batería", "Batterieladung", "Carga da bateria"), charge),
        line(tr(l, "Battery discharge", "Descarga de la batería", "Batterieentladung", "Descarga da bateria"), discharge),
    ];
    section.figure(charts::time_lines(&series, &ticks, "kWh", l),
        tr(l, "Monthly battery charge and discharge", "Carga y descarga mensual de la batería", "Monatliche Ladung und Entladung der Batterie", "Carga e descarga mensal da bateria"), view);
}

/// Annual plant energy flow from each source (PV, battery, grid, generator, vehicles) to each use.
pub(crate) fn energy_flow(view: &mut View, input: &ReportInput) -> Option<ContentSection> {
    let (p, l, r) = (input.project, input.lang, input.result);
    let b = &r.balance;
    let kwh = |series: &[f32]| series.iter().map(|&wh| f64::from(wh)).sum::<f64>() / 1000.0;
    let ev = kwh(&r.hourly.ev_wh);
    let heat = kwh(&r.hourly.heating_wh);
    if b.load_kwh <= 0.0 && p.storage.is_none() && ev <= 0.0 && heat <= 0.0 { return None; }
    let base = (b.load_kwh - ev - heat).max(0.0);
    let total = base + ev + heat;
    // Load consumers: (label, share of the annual consumption).
    let consumers: Vec<(String, f64)> = [
        (tr(l, "Consumption", "Consumo", "Verbrauch", "Consumo"), base),
        (tr(l, "Electric vehicles", "Vehículos eléctricos", "Elektrofahrzeuge", "Veículos elétricos"), ev),
        (tr(l, "Heat pump", "Bomba de calor", "Wärmepumpe", "Bomba de calor"), heat),
    ].into_iter().filter(|(_, v)| *v > 0.0).collect();
    let pv_to_battery = (b.batt_charge_kwh - b.batt_charge_grid_kwh - b.generator_charge_kwh).max(0.0);
    let pv_export = (b.export_kwh - b.batt_to_grid_kwh - b.ev_to_grid_kwh).max(0.0);
    // (source label, [(use index, kWh)]) with uses 0..consumers.len() the loads, then battery charge and grid export.
    let battery_use = consumers.len();
    let grid_use = consumers.len() + 1;
    let to_loads = |amount: f64| -> Vec<(usize, f64)> {
        if total <= 0.0 { return vec![]; }
        consumers.iter().enumerate().map(|(i, (_, v))| (i, amount * v / total)).collect()
    };
    let with = |mut loads: Vec<(usize, f64)>, extra: [(usize, f64); 2]| { loads.extend(extra); loads };
    let sources: Vec<(String, Vec<(usize, f64)>)> = vec![
        (tr(l, "PV generation", "Generación FV", "PV-Erzeugung", "Geração FV"), with(to_loads(b.pv_to_load_kwh), [(battery_use, pv_to_battery), (grid_use, pv_export)])),
        (tr(l, "Battery discharge", "Descarga de la batería", "Batterieentladung", "Descarga da bateria"), with(to_loads(b.battery_to_load_kwh), [(battery_use, 0.0), (grid_use, b.batt_to_grid_kwh)])),
        (tr(l, "Grid import", "Importación de red", "Netzbezug", "Importação da rede"), with(to_loads(b.grid_to_load_kwh), [(battery_use, b.batt_charge_grid_kwh), (grid_use, 0.0)])),
        (tr(l, "Generator", "Generador", "Generator", "Gerador"), with(to_loads(b.generator_to_load_kwh), [(battery_use, b.generator_charge_kwh), (grid_use, 0.0)])),
        (tr(l, "Vehicle batteries", "Baterías de vehículos", "Fahrzeugbatterien", "Baterias de veículos"), with(to_loads(b.ev_to_load_kwh), [(battery_use, 0.0), (grid_use, b.ev_to_grid_kwh)])),
    ];
    let mut uses: Vec<(String, f64)> = consumers.iter().map(|(label, _)| (label.clone(), 0.0)).collect();
    uses.push((tr(l, "Battery charge", "Carga de la batería", "Batterieladung", "Carga da bateria"), 0.0));
    uses.push((tr(l, "Grid export", "Exportación a la red", "Netzeinspeisung", "Exportação para a rede"), 0.0));
    let mut nodes: Vec<(String, f64)> = vec![];
    let mut flows = vec![];
    for (label, targets) in &sources {
        let kept: Vec<_> = targets.iter().filter(|(_, v)| *v >= 0.5).collect();
        if kept.is_empty() { continue; }
        let index = nodes.len();
        nodes.push((label.clone(), kept.iter().map(|(_, v)| v).sum()));
        for (to, v) in kept { uses[*to].1 += v; flows.push((index, *to, *v)); }
    }
    if flows.is_empty() { return None; }
    // Drop uses that receive nothing, remapping the flow indices.
    let keep: Vec<usize> = (0..uses.len()).filter(|&i| uses[i].1 >= 0.5).collect();
    let remap = |i: usize| keep.iter().position(|&k| k == i);
    let flows: Vec<_> = flows.into_iter().filter_map(|(a, b, v)| remap(b).map(|j| (a, j, v))).collect();
    let uses: Vec<_> = keep.iter().map(|&i| uses[i].clone()).collect();
    let mut section = ContentSection::new("energy_flow", tr(l, "Plant energy flow", "Flujo de energía de la instalación", "Energiefluss der Anlage", "Fluxo de energia da usina"));
    section.figure(charts::plant_flow(&nodes, &uses, &flows, l), tr(l, "Annual energy flow in kWh", "Flujo anual de energía en kWh", "Jährlicher Energiefluss in kWh", "Fluxo anual de energia em kWh"), view);
    section.table(vec![tr(l, "Source", "Origen", "Quelle", "Origem"), tr(l, "Delivered to", "Entregado a", "Geliefert an", "Entregue a"), "kWh".into()],
        flows.iter().map(|&(a, b, v)| vec![nodes[a].0.clone(), uses[b].0.clone(), l.num(v, 0)]));
    if consumers.len() > 1 {
        section.text(tr(l, "Energy supplied to the loads by each source is shared between the consumers in proportion to their annual consumption.",
            "La energía que cada origen entrega a las cargas se reparte entre los consumidores en proporción a su consumo anual.",
            "Die von jeder Quelle an die Verbraucher gelieferte Energie wird im Verhältnis zu deren Jahresverbrauch aufgeteilt.",
            "A energia que cada origem fornece às cargas é dividida entre os consumidores em proporção ao consumo anual."));
    }
    Some(section)
}
