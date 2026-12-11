// SPDX-License-Identifier: GPL-3.0-or-later
//! Report strings and number formatting for the launch locales (D-05).
use std::collections::HashMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lang { En, Es, De, PtBr, Fr, It, Pl, Cs, Tr }

impl Lang {
    pub fn parse(s: &str) -> Option<Lang> {
        let lower = s.to_ascii_lowercase();
        match lower.as_str() { "en" => Some(Lang::En), "es" | "es-co" => Some(Lang::Es), "de" => Some(Lang::De), "pt" | "pt-br" => Some(Lang::PtBr), other => {
            let base = other.split(['-', '_']).next().unwrap_or("");
            match base { "fr" => Some(Lang::Fr), "it" => Some(Lang::It), "pl" => Some(Lang::Pl), "cs" => Some(Lang::Cs), "tr" => Some(Lang::Tr), _ => None }
        } }
    }
    /// Every report language.
    pub const ALL: [Lang; 9] = [Lang::En, Lang::Es, Lang::De, Lang::PtBr, Lang::Fr, Lang::It, Lang::Pl, Lang::Cs, Lang::Tr];
    pub fn tag(self) -> &'static str { match self { Lang::En => "en", Lang::Es => "es", Lang::De => "de", Lang::PtBr => "pt", Lang::Fr => "fr", Lang::It => "it", Lang::Pl => "pl", Lang::Cs => "cs", Lang::Tr => "tr" } }
    fn idx(self) -> usize { self as usize }
    /// True for the languages whose inline phrases come from the phrase catalog.
    pub fn is_extra(self) -> bool { self.extra_idx().is_some() }
    /// Index into the `[fr, it, pl, cs, tr]` rows of the extra tables.
    fn extra_idx(self) -> Option<usize> { self.idx().checked_sub(4) }
    /// Day-month-year text as printed on the report.
    pub fn date(self, (y, m, d): (i32, u8, u8)) -> String {
        match self {
            Lang::En => format!("{y:04}-{m:02}-{d:02}"),
            Lang::Pl | Lang::Tr => format!("{d:02}.{m:02}.{y:04}"),
            Lang::Cs => format!("{d}. {m}. {y:04}"),
            _ => format!("{d:02}/{m:02}/{y:04}"),
        }
    }
    /// Money with the symbol where the locale puts it (`$1,234` in English, `1.234 €` elsewhere).
    pub fn money(self, v: f64, decimals: usize, currency: &str) -> String {
        let symbol = currency_symbol(currency);
        let amount = self.num(v, decimals);
        match (self, symbol) {
            (Lang::En, Some(sym)) if currency != "CHF" => if let Some(rest) = amount.strip_prefix('−') { format!("−{sym}{rest}") } else { format!("{sym}{amount}") },
            (_, Some(sym)) => format!("{amount}\u{a0}{sym}"),
            (_, None) => format!("{amount}\u{a0}{currency}"),
        }
    }
    /// Decimal and thousands separators.
    pub fn separators(self) -> (char, Option<char>) {
        match self { Lang::En => ('.', Some(',')), Lang::Es => (',', Some('.')), Lang::De => (',', Some('.')), Lang::PtBr => (',', Some('.')),
            Lang::Fr | Lang::Pl | Lang::Cs => (',', Some('\u{a0}')), Lang::It | Lang::Tr => (',', Some('.')) }
    }
    /// Format a number with `decimals` places using this locale.
    pub fn num(self, v: f64, decimals: usize) -> String {
        if !v.is_finite() { return "–".into(); }
        let (dec, thou) = self.separators();
        let s = format!("{:.*}", decimals, v.abs());
        let (int, frac) = s.split_once('.').map(|(a, b)| (a.to_string(), Some(b.to_string()))).unwrap_or((s.clone(), None));
        let mut grouped = String::new();
        // Spanish style guides omit the group separator for 4-digit numbers; keep it uniform for tables.
        for (i, ch) in int.chars().enumerate() {
            if i > 0 && (int.len() - i) % 3 == 0 { if let Some(t) = thou { grouped.push(t); } }
            grouped.push(ch);
        }
        let neg = if v < 0.0 && s.chars().any(|c| c != '0' && c != '.') { "−" } else { "" };
        match frac { Some(f) => format!("{neg}{grouped}{dec}{f}"), None => format!("{neg}{grouped}") }
    }
}

macro_rules! strings {
    ($($key:ident => [$en:expr, $es:expr, $de:expr, $pt:expr]),* $(,)?) => {
        pub fn table(lang: Lang) -> HashMap<&'static str, &'static str> {
            let mut m = HashMap::new();
            match lang.extra_idx() {
                None => { $( m.insert(stringify!($key), [$en, $es, $de, $pt][lang.idx()]); )* }
                Some(i) => {
                    $( m.insert(stringify!($key), $en); )*
                    for (key, row) in crate::i18n_strings::EXTRA { if let Some(slot) = m.get_mut(key) { *slot = row[i]; } }
                }
            }
            m
        }
        /// Keys of the string table.
        pub fn keys() -> Vec<&'static str> { vec![$(stringify!($key)),*] }
    };
}

strings! {
    title => ["Photovoltaic system proposal", "Propuesta de sistema fotovoltaico", "Angebot Photovoltaikanlage", "Proposta de sistema fotovoltaico"],
    prepared_for => ["Prepared for", "Preparado para", "Erstellt für", "Preparado para"],
    date => ["Date", "Fecha", "Datum", "Data"],
    project => ["Project", "Proyecto", "Projekt", "Projeto"],
    kpi_size => ["System size", "Potencia instalada", "Anlagenleistung", "Potência instalada"],
    kpi_energy => ["Annual energy", "Energía anual", "Jahresertrag", "Energia anual"],
    kpi_yield => ["Specific yield", "Rendimiento específico", "Spezifischer Ertrag", "Produtividade específica"],
    kpi_pr => ["Performance ratio", "Índice de rendimiento (PR)", "Performance Ratio", "Taxa de desempenho (PR)"],
    monthly_chart => ["Monthly energy to grid", "Energía mensual a la red", "Monatliche Netzeinspeisung", "Energia mensal para a rede"],
    system => ["System", "Sistema", "Anlage", "Sistema"],
    array => ["Array", "Campo", "Generatorfeld", "Arranjo"],
    module => ["Module", "Módulo", "Modul", "Módulo"],
    modules => ["Modules", "Módulos", "Module", "Módulos"],
    strings => ["Strings × modules per string", "Cadenas × módulos por cadena", "Strings × Module pro String", "Strings × módulos por string"],
    tilt => ["Tilt", "Inclinación", "Neigung", "Inclinação"],
    azimuth => ["Azimuth (from north)", "Azimut (desde el norte)", "Azimut (ab Nord)", "Azimute (a partir do norte)"],
    mounting => ["Mounting", "Montaje", "Montageart", "Montagem"],
    inverter => ["Inverter", "Inversor", "Wechselrichter", "Inversor"],
    dc_ac => ["DC/AC ratio", "Relación CC/CA", "DC/AC-Verhältnis", "Relação CC/CA"],
    site_weather => ["Site and weather data", "Sitio y datos meteorológicos", "Standort und Wetterdaten", "Local e dados meteorológicos"],
    location => ["Location", "Ubicación", "Standort", "Localização"],
    elevation => ["Elevation", "Altitud", "Höhe", "Altitude"],
    weather_source => ["Weather source", "Fuente meteorológica", "Wetterdatenquelle", "Fonte meteorológica"],
    ghi => ["Global horizontal irradiation", "Irradiación global horizontal", "Globalstrahlung horizontal", "Irradiação global horizontal"],
    poa => ["Irradiation in the module plane", "Irradiación en el plano de los módulos", "Einstrahlung in Modulebene", "Irradiação no plano dos módulos"],
    losses => ["Energy losses", "Pérdidas de energía", "Energieverluste", "Perdas de energia"],
    losses_intro => ["From the nominal energy at standard test conditions to the energy delivered to the grid. Each step is computed hourly; the steps add up exactly.", "Desde la energía nominal en condiciones estándar hasta la energía entregada a la red. Cada paso se calcula hora a hora; los pasos suman exactamente.", "Von der Nennenergie bei Standard-Testbedingungen bis zur ins Netz eingespeisten Energie. Jeder Schritt wird stündlich berechnet; die Schritte summieren sich exakt.", "Da energia nominal nas condições padrão até a energia entregue à rede. Cada etapa é calculada hora a hora; as etapas somam exatamente."],
    step => ["Step", "Paso", "Schritt", "Etapa"],
    energy => ["Energy", "Energía", "Energie", "Energia"],
    change => ["Change", "Variación", "Änderung", "Variação"],
    month => ["Month", "Mes", "Monat", "Mês"],
    monthly_table => ["Monthly results", "Resultados mensuales", "Monatliche Ergebnisse", "Resultados mensais"],
    assumptions => ["Assumptions and methods", "Supuestos y métodos", "Annahmen und Methoden", "Premissas e métodos"],
    soiling => ["Soiling", "Suciedad", "Verschmutzung", "Sujidade"],
    lid => ["Light-induced degradation", "Degradación inducida por luz", "Lichtinduzierte Degradation", "Degradação induzida pela luz"],
    mismatch => ["Mismatch", "Desajuste", "Mismatch", "Descasamento"],
    dc_wiring => ["DC wiring", "Cableado CC", "DC-Verkabelung", "Cabeamento CC"],
    ac_wiring => ["AC wiring", "Cableado CA", "AC-Verkabelung", "Cabeamento CA"],
    availability => ["Availability losses", "Pérdidas por disponibilidad", "Verfügbarkeitsverluste", "Perdas por disponibilidade"],
    models => ["Models", "Modelos", "Modelle", "Modelos"],
    models_text => ["Solar position: NREL SPA. Sky diffuse: %MODEL%. Reflection: %IAM%. Module: %PV_MODEL%. Temperature: %TEMP%. Inverter: PVWatts efficiency curve with power limit.", "Posición solar: NREL SPA. Difusa del cielo: %MODEL%. Reflexión: %IAM%. Módulo: %PV_MODEL%. Temperatura: %TEMP%. Inversor: curva de eficiencia PVWatts con límite de potencia.", "Sonnenstand: NREL SPA. Diffusstrahlung: %MODEL%. Reflexion: %IAM%. Modul: %PV_MODEL%. Temperatur: %TEMP%. Wechselrichter: PVWatts-Wirkungsgradkurve mit Leistungsbegrenzung.", "Posição solar: NREL SPA. Difusa do céu: %MODEL%. Reflexão: %IAM%. Módulo: %PV_MODEL%. Temperatura: %TEMP%. Inversor: curva de eficiência PVWatts com limite de potência."],
    single_diode => ["CEC six-parameter single-diode model", "modelo de un diodo de seis parámetros CEC", "CEC-Eindiodenmodell mit sechs Parametern", "modelo de diodo único CEC de seis parâmetros"],
    two_diode => ["two-diode model", "modelo de dos diodos", "Zweidiodenmodell", "modelo de dois diodos"],
    pvsol_empirical => ["empirical part-load model (PV*SOL-compatible)", "modelo empírico de carga parcial (compatible con PV*SOL)", "empirisches Teillastmodell (PV*SOL-kompatibel)", "modelo empírico de carga parcial (compatível com PV*SOL)"],
    two_diode_pvsol => ["two-diode model (PV*SOL-compatible fit)", "modelo de dos diodos (ajuste compatible con PV*SOL)", "Zweidiodenmodell (PV*SOL-kompatible Anpassung)", "modelo de dois diodos (ajuste compatível com PV*SOL)"],
    notes => ["Notes", "Notas", "Hinweise", "Observações"],
    disclaimer => ["This simulation uses the weather data identified in the report. Actual production varies with weather, shading, equipment and operation.", "La simulación utiliza los datos meteorológicos indicados en el informe. La producción real varía según el clima, las sombras, los equipos y la operación.", "Die Simulation verwendet die im Bericht angegebenen Wetterdaten. Der tatsächliche Ertrag hängt von Wetter, Verschattung, Komponenten und Betrieb ab.", "A simulação usa os dados meteorológicos indicados no relatório. A produção real varia com o clima, o sombreamento, os equipamentos e a operação."],
    run_info => ["Calculation record", "Registro de cálculo", "Berechnungsprotokoll", "Registro de cálculo"],
    page => ["Page", "Página", "Seite", "Página"],
    generated_with => ["Generated with SolarCraft", "Generado con SolarCraft", "Erstellt mit SolarCraft", "Gerado com SolarCraft"],
    open_rack => ["Open rack", "Estructura abierta", "Freistehend", "Estrutura aberta"],
    roof_mounted => ["Roof-mounted (ventilated)", "Sobre cubierta (ventilado)", "Aufdach (hinterlüftet)", "Sobre telhado (ventilado)"],
    integrated => ["Building-integrated", "Integrado en edificio", "Gebäudeintegriert", "Integrado à edificação"],
    total => ["Total", "Total", "Summe", "Total"],
    irradiation => ["Irradiation in the module plane", "Irradiación en el plano de los módulos", "Einstrahlung in Modulebene", "Irradiação no plano dos módulos"],
    irr_ghi => ["Global horizontal irradiation", "Irradiación global horizontal", "Globalstrahlung horizontal", "Irradiação global horizontal"],
    irr_spectral => ["After spectral correction", "Tras la corrección espectral", "Nach Spektralkorrektur", "Após correção espectral"],
    irr_poa => ["Global incident in plane", "Global incidente en el plano", "Globalstrahlung in Modulebene", "Global incidente no plano"],
    irr_shading => ["Near shading (obstacles)", "Sombreado cercano (obstáculos)", "Nahverschattung (Hindernisse)", "Sombreamento próximo (obstáculos)"],
    irr_iam => ["Reflection (incidence angle)", "Reflexión (ángulo de incidencia)", "Reflexion (Einfallswinkel)", "Reflexão (ângulo de incidência)"],
    irr_soiling => ["Soiling", "Suciedad", "Verschmutzung", "Sujidade"],
    irr_snow => ["Snow cover", "Nieve", "Schneebedeckung", "Neve"],
    irr_effective => ["Effective irradiation on modules", "Irradiación efectiva en los módulos", "Effektive Einstrahlung auf Module", "Irradiação efetiva nos módulos"],
    roof_plan => ["Roof layout", "Distribución en el techo", "Dachbelegung", "Distribuição no telhado"],
    roof_caption => ["%N% modules · eave at the bottom · setback %S% m", "%N% módulos · alero abajo · retiro %S% m", "%N% Module · Traufe unten · Randabstand %S% m", "%N% módulos · beiral embaixo · recuo %S% m"],
    note_horizon => ["The weather data already include shading by the distant horizon (terrain).", "Los datos meteorológicos ya incluyen el sombreado del horizonte lejano (relieve).", "Die Wetterdaten enthalten bereits die Verschattung durch den fernen Horizont (Gelände).", "Os dados meteorológicos já incluem o sombreamento do horizonte distante (relevo)."],
    note_shading => ["%S%: the model traces direct shade from roof obstacles at each simulation step and uses the visible sky to adjust diffuse irradiance.", "%S%: el modelo traza la sombra directa de los obstáculos en cada paso de simulación y ajusta la irradiancia difusa según el cielo visible.", "%S%: Das Modell berechnet in jedem Simulationsschritt den direkten Schatten der Dachhindernisse und passt die diffuse Einstrahlung an den sichtbaren Himmel an.", "%S%: o modelo calcula a sombra direta dos obstáculos a cada passo da simulação e ajusta a irradiância difusa pelo céu visível."],
    note_mpp => ["%S%: %N% hours with the string voltage outside the inverter MPP range.", "%S%: %N% horas con la tensión de cadena fuera del rango MPP del inversor.", "%S%: %N% Stunden mit Stringspannung außerhalb des MPP-Bereichs des Wechselrichters.", "%S%: %N% horas com a tensão de string fora da faixa MPP do inversor."],
    weather_tmy => ["Typical meteorological year", "Año meteorológico típico", "Typisches meteorologisches Jahr", "Ano meteorológico típico"],
}

/// English wording of the energy-ledger step labels that have localised text.
pub(crate) fn step_english(key: &str) -> Option<&'static str> {
    Some(match key {
        "nominal" => "Nominal energy (STC efficiency)", "irradiance_level" => "Irradiance level", "temperature" => "Module temperature",
        "mpp_window" => "Inverter input limits (MPP window, current)", "strings" => "Parallel-string mismatch", "quality" => "Module quality",
        "dc_out" => "DC output of the array", "inverter" => "Inverter efficiency", "clipping" => "Power-limit clipping",
        "night" => "Inverter night consumption", "grid" => "Energy to the grid", "mppt_adaptation" => "MPPT adaptation", _ => return None,
    })
}

/// Currency symbol for common ISO codes.
pub fn currency_symbol(code: &str) -> Option<&'static str> {
    Some(match code.to_ascii_uppercase().as_str() {
        "USD" => "$", "EUR" => "€", "GBP" => "£", "JPY" => "¥", "PLN" => "zł", "CZK" => "Kč", "TRY" => "₺", "BRL" => "R$", "CHF" => "CHF", "INR" => "₹", _ => return None,
    })
}

/// Translate an inline English phrase passed to `tr` for the five extra languages. `{}` in a
/// catalog key matches any text (a value already formatted); it is substituted into the translation.
/// Unknown phrases stay English.
pub fn phrase(lang: Lang, en: &str) -> String {
    use std::sync::OnceLock;
    static EXACT: OnceLock<HashMap<&'static str, &'static [&'static str; 5]>> = OnceLock::new();
    let Some(i) = lang.extra_idx() else { return en.to_string() };
    let exact = EXACT.get_or_init(|| crate::i18n_phrases::PHRASES.iter().map(|(k, v)| (*k, v)).collect());
    if let Some(row) = exact.get(en) { return row[i].to_string(); }
    for (key, row) in crate::i18n_phrases::PHRASES.iter().filter(|(k, _)| k.contains("{}")) {
        if let Some(values) = match_template(key, en) {
            let mut out = String::new();
            let mut it = values.into_iter();
            let mut parts = row[i].split("{}");
            out.push_str(parts.next().unwrap_or(""));
            for part in parts { out.push_str(it.next().unwrap_or("")); out.push_str(part); }
            return out;
        }
    }
    en.to_string()
}

fn match_template<'a>(template: &str, text: &'a str) -> Option<Vec<&'a str>> {
    let parts: Vec<&str> = template.split("{}").collect();
    let (first, last) = (parts[0], parts[parts.len() - 1]);
    let mut rest = text.strip_prefix(first)?;
    let mut out = vec![];
    for lit in &parts[1..parts.len() - 1] {
        let at = rest.find(lit)?;
        out.push(&rest[..at]);
        rest = &rest[at + lit.len()..];
    }
    let body = rest.strip_suffix(last)?;
    out.push(body);
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn extra_languages_parse_and_format() {
        for (tag, lang) in [("fr", Lang::Fr), ("it-IT", Lang::It), ("pl", Lang::Pl), ("cs", Lang::Cs), ("tr", Lang::Tr), ("fr_CA", Lang::Fr)] { assert_eq!(Lang::parse(tag), Some(lang)); }
        assert_eq!(Lang::Fr.num(12345.678, 1), "12\u{a0}345,7");
        assert_eq!(Lang::It.num(12345.678, 1), "12.345,7");
        assert_eq!(Lang::Tr.num(0.5, 2), "0,50");
        assert_eq!(Lang::Cs.date((2026, 3, 7)), "7. 3. 2026");
        assert_eq!(Lang::Pl.date((2026, 3, 7)), "07.03.2026");
        assert_eq!(Lang::En.money(1234.6, 0, "USD"), "$1,235");
        assert_eq!(Lang::De.money(1234.6, 0, "EUR"), "1.235\u{a0}€");
        assert_eq!(Lang::Pl.money(10.0, 2, "PLN"), "10,00\u{a0}zł");
    }

    #[test]
    fn phrase_templates_substitute_values() {
        assert_eq!(phrase(Lang::Fr, "ASHRAE incidence-angle model (b0 = 0,050)"), "modèle ASHRAE d'angle d'incidence (b0 = 0,050)");
        assert_eq!(phrase(Lang::Pl, "Inverter"), "Falownik");
        assert_eq!(phrase(Lang::Tr, "not in the catalog"), "not in the catalog");
    }

    /// Words, symbols and acronyms that are legitimately written the same as in English.
    const SAME_AS_ENGLISH: &[&str] = &["Model", "Minimum", "Maximum", "Status", "Circuit", "Modules", "Dimensions", "Maintenance", "Net metering", "Cash flow",
        "Generator", "Microinverter", "Inverter / MPPT", "PV DC", "Limit (%)", "Minimum (kA)", "Maximum (kA)", "Charge kWh", "Generator kWh", "Generator (kWh)", "Grid", "Date", "Page", "Total",
        "Source", "Charge", "Charge (kWh)", "Rating", "Incident", "Module", "Fuel", "Inverter", "Batterie", "Batterie (kWh)", "Import", "Discharge", "Group", "Mismatch", "Inputs", "Pass", "Fail", "Incomplete"];

    #[test]
    fn every_key_in_every_language() {
        let en = table(Lang::En);
        let keys = keys();
        assert_eq!(keys.len(), crate::i18n_strings::EXTRA.len(), "extra table row count");
        for (k, (name, _)) in keys.iter().zip(crate::i18n_strings::EXTRA) { assert_eq!(k, name, "extra table out of order at {k}"); }
        let placeholders = |t: &str| { let mut v: Vec<String> = t.match_indices('%').map(|(i, _)| t[i..].chars().take_while(|c| c.is_alphanumeric() || *c == '%' || *c == '_').collect()).collect(); v.sort(); v };
        for lang in Lang::ALL {
            let t = table(lang);
            for key in &keys {
                let v = t[key];
                assert!(!v.trim().is_empty(), "{lang:?}/{key} is empty");
                if lang != Lang::En && lang.is_extra() {
                    assert!(v != en[key] || SAME_AS_ENGLISH.contains(&v) || en[key].len() < 5, "{lang:?}/{key} is still English: {v}");
                    assert_eq!(placeholders(v), placeholders(en[key]), "{lang:?}/{key} placeholders");
                }
            }
        }
        for (en_text, row) in crate::i18n_phrases::PHRASES {
            assert_eq!(en_text.matches("{}").count(), row[0].matches("{}").count());
            for (i, v) in row.iter().enumerate() {
                assert!(!v.trim().is_empty(), "{en_text} language {i} empty");
                assert_eq!(v.matches("{}").count(), en_text.matches("{}").count(), "{en_text} language {i} placeholders");
                assert!(v != en_text || SAME_AS_ENGLISH.contains(en_text) || en_text.contains("kA") || en_text.len() < 5, "{en_text} language {i} still English");
            }
        }
    }

    /// Every English phrase handed to `tr` (or the channel label helper) has a catalog entry.
    #[test]
    fn inline_phrases_are_in_the_catalog() {
        let sources = [include_str!("lib.rs"), include_str!("profiles.rs"), include_str!("detail.rs"), include_str!("bom.rs"), include_str!("channels.rs"), include_str!("sld.rs"), include_str!("short.rs")];
        let catalog: std::collections::HashSet<&str> = crate::i18n_phrases::PHRASES.iter().map(|(k, _)| *k).collect();
        let mut missing = vec![];
        for src in sources {
            for marker in ["tr(l,", "tr(lang,", "=> t("] {
                for (at, _) in src.match_indices(marker) {
                    let rest = &src[at + marker.len()..];
                                        let rest = rest.trim_start();
                    let Some(body) = rest.strip_prefix('"') else { continue };
                    let mut end = 0; let b = body.as_bytes();
                    while end < b.len() && b[end] != b'"' { if b[end] == b'\\' { end += 1; } end += 1; }
                    let text = &body[..end.min(body.len())];
                    if !catalog.contains(text) { missing.push(text.to_string()); }
                }
            }
        }
        assert!(missing.is_empty(), "phrases missing from i18n_phrases.rs: {missing:#?}");
    }

    #[test]
    fn locale_numbers() {
        assert_eq!(Lang::En.num(12345.678, 1), "12,345.7");
        assert_eq!(Lang::Es.num(12345.678, 1), "12.345,7");
        assert_eq!(Lang::De.num(-0.5, 2), "−0,50");
        assert_eq!(Lang::PtBr.num(999.0, 0), "999");
    }
}

pub fn month_abbr(lang: Lang) -> [&'static str; 12] {
    match lang {
        Lang::En => ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"],
        Lang::Es => ["ene", "feb", "mar", "abr", "may", "jun", "jul", "ago", "sep", "oct", "nov", "dic"],
        Lang::De => ["Jan", "Feb", "Mär", "Apr", "Mai", "Jun", "Jul", "Aug", "Sep", "Okt", "Nov", "Dez"],
        Lang::PtBr => ["jan", "fev", "mar", "abr", "mai", "jun", "jul", "ago", "set", "out", "nov", "dez"],
        Lang::Fr => ["janv.", "févr.", "mars", "avr.", "mai", "juin", "juil.", "août", "sept.", "oct.", "nov.", "déc."],
        Lang::It => ["gen", "feb", "mar", "apr", "mag", "giu", "lug", "ago", "set", "ott", "nov", "dic"],
        Lang::Pl => ["sty", "lut", "mar", "kwi", "maj", "cze", "lip", "sie", "wrz", "paź", "lis", "gru"],
        Lang::Cs => ["led", "úno", "bře", "dub", "kvě", "čvn", "čvc", "srp", "zář", "říj", "lis", "pro"],
        Lang::Tr => ["Oca", "Şub", "Mar", "Nis", "May", "Haz", "Tem", "Ağu", "Eyl", "Eki", "Kas", "Ara"],
    }
}
