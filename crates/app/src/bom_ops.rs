// SPDX-License-Identifier: GPL-3.0-or-later
//! Bill of materials, protection devices and AC phase balance of the active design.
use crate::{get_project, Result};
use serde_json::{json, Value};
use std::path::Path;

fn active(path: &Path) -> Result<solarcraft_model::Project> {
    Ok(solarcraft_model::workflow::Workflow::active(&get_project(path)?).into_owned())
}

/// Grouped line items: category, manufacturer, model, quantity, unit and the design source.
pub fn bill_of_materials(path: &Path) -> Result<Value> {
    let bom = solarcraft_model::bom::bill_of_materials(&active(path)?);
    Ok(serde_json::to_value(bom).unwrap_or(Value::Null))
}

/// Suggested string fuses, DC isolators, AC breakers, RCDs and SPDs with the rule each follows.
pub fn protection_devices(path: &Path) -> Result<Value> {
    let devices = solarcraft_model::devices::select(&active(path)?);
    Ok(json!({"devices": devices, "document": "docs/electrical-protection.md"}))
}

/// Per-phase apparent power and the unbalance against the limit.
pub fn phase_report(path: &Path) -> Result<Value> {
    Ok(serde_json::to_value(solarcraft_model::phases::analyse(&active(path)?)).unwrap_or(Value::Null))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn methods_answer_for_a_new_project() {
        let dir = std::env::temp_dir().join(format!("sc-bom-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("p.solarcraft");
        let _ = std::fs::remove_file(&f);
        crate::create_project(&f, "BOM", 48.0, 11.0, Some(6.0)).unwrap();
        let bom = bill_of_materials(&f).unwrap();
        let modules: f64 = bom["lines"].as_array().unwrap().iter().filter(|l| l["category"] == "module").map(|l| l["quantity"].as_f64().unwrap()).sum();
        assert_eq!(modules, f64::from(bom["module_count"].as_u64().unwrap() as u32));
        assert!(modules > 0.0);
        assert!(!protection_devices(&f).unwrap()["devices"].as_array().unwrap().is_empty());
        assert_eq!(phase_report(&f).unwrap()["exceeded"], json!(false));
        std::fs::remove_dir_all(&dir).ok();
    }
}
