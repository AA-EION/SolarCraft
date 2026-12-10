// SPDX-License-Identifier: GPL-3.0-or-later
//! Bill of materials section of the System Planner report.
use crate::{tr, ContentSection, ReportInput};

fn category(l: crate::i18n::Lang, key: &str) -> String {
    match key {
        "module" => tr(l, "PV module", "Módulo FV", "PV-Modul", "Módulo FV"),
        "inverter" => tr(l, "Inverter", "Inversor", "Wechselrichter", "Inversor"),
        "microinverter" => tr(l, "Microinverter", "Microinversor", "Mikro-Wechselrichter", "Microinversor"),
        "optimizer" => tr(l, "Power optimizer", "Optimizador de potencia", "Leistungsoptimierer", "Otimizador de potência"),
        "battery" => tr(l, "Battery", "Batería", "Batterie", "Bateria"),
        "battery_inverter" => tr(l, "Battery inverter", "Inversor de batería", "Batteriewechselrichter", "Inversor de bateria"),
        "generator" => tr(l, "Generator", "Generador", "Generator", "Gerador"),
        "dc_cable" => tr(l, "DC cable", "Cable CC", "DC-Kabel", "Cabo CC"),
        "ac_cable" => tr(l, "AC cable", "Cable CA", "AC-Kabel", "Cabo CA"),
        "string_connector" => tr(l, "String connector", "Conector de cadena", "String-Steckverbinder", "Conector de string"),
        "mounting" => tr(l, "Mounting", "Montaje", "Montage", "Montagem"),
        "string_fuse" => tr(l, "String fuse", "Fusible de cadena", "String-Sicherung", "Fusível de string"),
        "dc_isolator" => tr(l, "DC isolator", "Seccionador CC", "DC-Trenner", "Seccionador CC"),
        "spd_dc" => tr(l, "DC surge protection", "Protección contra sobretensiones CC", "DC-Überspannungsschutz", "Proteção contra surtos CC"),
        "ac_breaker" => tr(l, "AC breaker", "Interruptor CA", "AC-Leitungsschutzschalter", "Disjuntor CA"),
        "rcd" => tr(l, "Residual-current device", "Diferencial", "Fehlerstrom-Schutzschalter", "Dispositivo diferencial residual"),
        "spd_ac" => tr(l, "AC surge protection", "Protección contra sobretensiones CA", "AC-Überspannungsschutz", "Proteção contra surtos CA"),
        other => other.to_string(),
    }
}

fn source(l: crate::i18n::Lang, text: &str) -> String {
    text.split("; ").map(|part| {
        let (head, tail) = part.split_once(": ").map_or((part, None), |(h, t)| (h, Some(t)));
        let head = match head {
            "electrical stringing" => tr(l, "electrical stringing", "cableado de cadenas", "Stringplanung", "stringing elétrico"),
            "cable plan" => tr(l, "cable plan", "plan de cables", "Kabelplan", "plano de cabos"),
            "3D scene" => tr(l, "3D scene", "escena 3D", "3D-Szene", "cena 3D"),
            "3D scene string routes" => tr(l, "3D scene string routes", "rutas de cadenas de la escena 3D", "String-Wege der 3D-Szene", "rotas de strings da cena 3D"),
            "protection devices" => tr(l, "protection devices", "dispositivos de protección", "Schutzeinrichtungen", "dispositivos de proteção"),
            "storage" => tr(l, "storage", "almacenamiento", "Speicher", "armazenamento"),
            other => other.to_string(),
        };
        let tail = tail.map(|t| if t == "two per string" { tr(l, "two per string", "dos por cadena", "zwei je String", "dois por string") } else { t.to_string() });
        tail.map_or(head.clone(), |t| format!("{head}: {t}"))
    }).collect::<Vec<_>>().join("; ")
}

pub(crate) fn section(input: &ReportInput) -> ContentSection {
    let l = input.lang;
    let active = solarcraft_model::workflow::Workflow::active(input.project);
    let bom = solarcraft_model::bom::bill_of_materials(&active);
    let mut s = ContentSection::new("bill_of_materials", tr(l, "Bill of materials", "Lista de materiales", "Stückliste", "Lista de materiais"));
    s.text(tr(l, "Quantities follow the design: electrical stringing, cable plan, 3D scene and the suggested protection devices. Confirm protection ratings against local rules and the manufacturers' documents.",
        "Las cantidades siguen el diseño: cableado de cadenas, plan de cables, escena 3D y los dispositivos de protección sugeridos. Confirme las protecciones con la normativa local y los documentos de los fabricantes.",
        "Die Mengen folgen der Planung: Stringplanung, Kabelplan, 3D-Szene und die vorgeschlagenen Schutzeinrichtungen. Schutzwerte sind mit den lokalen Vorschriften und den Herstellerunterlagen zu prüfen.",
        "As quantidades seguem o projeto: stringing elétrico, plano de cabos, cena 3D e os dispositivos de proteção sugeridos. Confirme as proteções com as normas locais e os documentos dos fabricantes."));
    s.table(vec![
        tr(l, "Category", "Categoría", "Kategorie", "Categoria"),
        tr(l, "Manufacturer", "Fabricante", "Hersteller", "Fabricante"),
        tr(l, "Model", "Modelo", "Modell", "Modelo"),
        tr(l, "Quantity", "Cantidad", "Anzahl", "Quantidade"),
        tr(l, "Unit", "Unidad", "Einheit", "Unidade"),
        tr(l, "Source", "Origen", "Quelle", "Origem"),
    ], bom.lines.iter().map(|line| {
        let us = crate::units::of(input.project);
        let unit = match line.unit { "pcs" => tr(l, "pcs", "uds", "Stk", "un"), "m" => crate::units::length_unit(us).to_string(), other => other.to_string() };
        let quantity = if line.unit == "m" { l.num(crate::units::length(us, line.quantity), 1) } else { l.num(line.quantity, 0) };
        vec![category(l, line.category), if line.manufacturer.is_empty() { "–".into() } else { line.manufacturer.clone() },
            line.model.clone(), quantity, unit, source(l, &line.source)]
    }));
    s
}
