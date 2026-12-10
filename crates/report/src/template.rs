// SPDX-License-Identifier: GPL-3.0-or-later
//! Company report templates (RPT-005): identity, colours, footer, default sections per profile and
//! section names, applied to a finished [`View`] so every profile and both formats share them.
use crate::{Brand, View};
use base64::{engine::general_purpose::STANDARD, Engine};
use solarcraft_model::report::ReportTemplate;

const PRIMARY: &str = "#0f5c63";
const SECONDARY: &str = "#2563eb";

impl View {
    /// Apply a template. A view without a template is untouched.
    pub fn apply_template(&mut self, t: &ReportTemplate) -> Result<(), String> {
        t.validate()?;
        let mut brand = Brand { company_name: t.company_name.clone(), company_address: t.company_address.clone(), company_contact: t.company_contact.clone(),
            primary: t.primary_color.clone(), accent: t.accent_color.clone(), logo_file: None };
        if !t.footer_text.is_empty() { self.footer = format!("{} · {}", t.footer_text, self.footer); }
        for (from, to) in [(PRIMARY, &t.primary_color), (SECONDARY, &t.accent_color)] {
            if let Some(color) = to { for svg in &mut self.figures { *svg = svg.replace(from, color); } }
        }
        if let Some(logo) = &t.logo {
            let bytes = STANDARD.decode(logo.data_base64.trim()).map_err(|e| format!("logo is not valid base64: {e}"))?;
            if bytes.len() > solarcraft_model::report::MAX_LOGO_BYTES { return Err("logo is too large".into()); }
            let ext = if logo.mime == "image/png" { "png" } else { "jpg" };
            brand.logo_file = Some(format!("logo.{ext}"));
            self.logo = Some((bytes, ext));
        }
        if let Some(ids) = t.default_sections.get(self.report_type.tag()) {
            self.contents.retain(|section| ids.iter().any(|id| id == section.id));
        }
        if let Some(order) = t.section_order.get(self.report_type.tag()) {
            // Stable: listed sections first in the listed order, the others after them in their built-in order.
            let rank = |id: &str| order.iter().position(|o| o == id).unwrap_or(usize::MAX);
            self.contents.sort_by_key(|section| rank(section.id));
        }
        for section in &mut self.contents {
            if let Some(name) = t.section_names.get(section.id).filter(|n| !n.trim().is_empty()) { section.title = name.clone(); }
        }
        let has_brand = !brand.company_name.is_empty() || !brand.company_address.is_empty() || !brand.company_contact.is_empty()
            || brand.primary.is_some() || brand.accent.is_some() || brand.logo_file.is_some();
        self.brand = has_brand.then_some(brand);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use solarcraft_model::report::ReportTemplate;
    #[test]
    fn template_round_trips_and_validates() {
        let mut t = ReportTemplate { name: "Acme".into(), company_name: "Acme Solar".into(), primary_color: Some("#112233".into()), ..Default::default() };
        t.section_names.insert("production".into(), "Yield".into());
        t.default_sections.insert("customer_short".into(), vec!["production".into()]);
        let json = serde_json::to_string(&t).unwrap();
        assert!(!json.contains("footer_text") && !json.contains("logo"));
        assert_eq!(serde_json::from_str::<ReportTemplate>(&json).unwrap(), t);
        assert!(t.validate().is_ok());
        t.primary_color = Some("teal".into());
        assert!(t.validate().is_err());
    }
}
