// SPDX-License-Identifier: GPL-3.0-or-later
//! Report names of the hourly channels (`solarcraft_engine::series`) in the four report languages.
use crate::{i18n::Lang, tr};

/// Localised label of a channel; channels without a translation keep the engine's English label.
pub fn label(l: Lang, key: &str, fallback: &str) -> String {
    let t = |en: &str, es: &str, de: &str, pt: &str| tr(l, en, es, de, pt);
    match key {
        "poa_w_m2" => t("Irradiance in the module plane", "Irradiancia en el plano de los módulos", "Einstrahlung in Modulebene", "Irradiância no plano dos módulos"),
        "t_cell_c" => t("Module temperature", "Temperatura del módulo", "Modultemperatur", "Temperatura do módulo"),
        "pv_dc" => t("PV DC energy", "Energía FV en CC", "PV-DC-Energie", "Energia FV em CC"),
        "pv_ac" => t("PV AC energy", "Energía FV en CA", "PV-AC-Energie", "Energia FV em CA"),
        "clipped" => t("Inverter clipping", "Recorte del inversor", "Wechselrichter-Begrenzung", "Corte do inversor"),
        "curtailed" => t("Curtailed energy", "Energía limitada", "Abgeregelte Energie", "Energia limitada"),
        "load" => t("Consumption", "Consumo", "Verbrauch", "Consumo"),
        "load_served" => t("Consumption served", "Consumo atendido", "Versorgter Verbrauch", "Consumo atendido"),
        "unserved" => t("Unserved demand", "Demanda no atendida", "Nicht versorgter Bedarf", "Demanda não atendida"),
        "pv_to_load" => t("PV used directly", "FV usada directamente", "PV-Direktverbrauch", "FV usada diretamente"),
        "battery_to_load" => t("Battery to consumption", "Batería al consumo", "Batterie zum Verbrauch", "Bateria para o consumo"),
        "grid_to_load" => t("Grid to consumption", "Red al consumo", "Netz zum Verbrauch", "Rede para o consumo"),
        "generator_to_load" => t("Generator to consumption", "Generador al consumo", "Generator zum Verbrauch", "Gerador para o consumo"),
        "batt_charge" => t("Battery charge", "Carga de la batería", "Batterieladung", "Carga da bateria"),
        "batt_charge_grid" => t("Battery charge from the grid", "Carga de la batería desde la red", "Batterieladung aus dem Netz", "Carga da bateria pela rede"),
        "batt_discharge" => t("Battery discharge", "Descarga de la batería", "Batterieentladung", "Descarga da bateria"),
        "batt_to_grid" => t("Battery to grid", "Batería a la red", "Batterie ins Netz", "Bateria para a rede"),
        "soc_pct" => t("Battery state of charge", "Estado de carga de la batería", "Batterie-Ladezustand", "Estado de carga da bateria"),
        "import" => t("Grid import", "Importación de la red", "Netzbezug", "Importação da rede"),
        "export" => t("Grid export", "Exportación a la red", "Netzeinspeisung", "Exportação para a rede"),
        "generator" => t("Generator energy", "Energía del generador", "Generatorenergie", "Energia do gerador"),
        "ac_cable_loss" => t("AC wiring loss", "Pérdida en cableado CA", "AC-Leitungsverlust", "Perda no cabeamento CA"),
        "dc_cable_loss" => t("DC wiring loss", "Pérdida en cableado CC", "DC-Leitungsverlust", "Perda no cabeamento CC"),
        "ev_charging" => t("Electric vehicle charging", "Carga del vehículo eléctrico", "Elektrofahrzeugladung", "Carregamento do veículo elétrico"),
        "heating" => t("Heating electricity", "Electricidad de calefacción", "Heizstrom", "Eletricidade de aquecimento"),
        "heat_store_kwh" => t("Heat store content", "Contenido del almacén térmico", "Wärmespeicherinhalt", "Conteúdo do armazenamento térmico"),
        _ => fallback.to_string(),
    }
}
