// SPDX-License-Identifier: GPL-3.0-or-later
//! Editable DOCX export (docx-rs) from the same view model as the PDF.
//! Charts are rasterised from the same SVGs with resvg.
use crate::{ContentBlock, View};
use docx_rs::*;

pub(crate) fn svg_to_png(svg: &str, scale: f32) -> Result<(Vec<u8>, u32, u32), String> {
    let mut opt = resvg::usvg::Options::default();
    let db = opt.fontdb_mut();
    for f in crate::FONTS { db.load_font_data(f.to_vec()); }
    db.set_sans_serif_family(crate::charts::FONT);
    let tree = resvg::usvg::Tree::from_str(svg, &opt).map_err(|e| e.to_string())?;
    let size = tree.size().to_int_size().scale_by(scale).ok_or("bad size")?;
    let mut pix = resvg::tiny_skia::Pixmap::new(size.width(), size.height()).ok_or("pixmap")?;
    pix.fill(resvg::tiny_skia::Color::WHITE);
    resvg::render(&tree, resvg::tiny_skia::Transform::from_scale(scale, scale), &mut pix.as_mut());
    Ok((pix.encode_png().map_err(|e| e.to_string())?, size.width(), size.height()))
}

const TEAL: &str = "0F5C63";
const MUTED: &str = "6B7280";

/// Editable documents use a font every office suite has (LibreOffice maps Calibri to metric-compatible Carlito).
const DOC_FONT: &str = "Calibri";
fn text(t: &str) -> Run { Run::new().add_text(t).fonts(RunFonts::new().ascii(DOC_FONT).hi_ansi(DOC_FONT).cs(DOC_FONT)) }
fn para(t: &str) -> Paragraph { Paragraph::new().add_run(text(t).size(20)) }
fn heading(t: &str, color: &str) -> Paragraph {
    Paragraph::new().add_run(text(t).size(28).bold().color(color))
        .line_spacing(LineSpacing::new().before(280).after(100)).keep_next(true).keep_lines(true)
}

fn table_of<const N: usize>(header: Option<&[String; N]>, rows: &[[String; N]]) -> Table {
    let widths: Vec<usize> = match N { 2 => vec![5600, 4000], 3 => vec![5600, 2000, 2000], 4 => vec![3600, 2000, 2000, 2000], _ => vec![9600 / N; N] };
    let mk_row = |cells: &[String; N], bold: bool| TableRow::new(cells.iter().enumerate().map(|(i, c)| {
        let mut r = text(c).size(19);
        if bold { r = r.bold().color(MUTED); }
        let mut p = Paragraph::new().add_run(r);
        if i > 0 { p = p.align(AlignmentType::Right); }
        TableCell::new().add_paragraph(p).width(widths[i], WidthType::Dxa)
    }).collect()).cant_split();
    let mut rows_v = vec![];
    if let Some(h) = header { rows_v.push(mk_row(h, true)); }
    rows_v.extend(rows.iter().map(|r| mk_row(r, false)));
    // Full text width (≈ 16.9 cm = 9600 twips); first column wider for labels.
    let grid: Vec<usize> = match N { 2 => vec![5600, 4000], 3 => vec![5600, 2000, 2000], 4 => vec![3600, 2000, 2000, 2000], _ => vec![9600 / N; N] };
    Table::new(rows_v).set_grid(grid.clone()).width(9600, WidthType::Dxa).layout(TableLayoutType::Fixed)
}

fn image_para(svg: &str, width_emu: u32) -> Result<Paragraph, String> {
    let (png, w, h) = svg_to_png(svg, 2.0)?;
    let height_emu = (width_emu as f64 * h as f64 / w as f64) as u32;
    Ok(Paragraph::new().add_run(Run::new().add_image(Pic::new(&png).size(width_emu, height_emu))))
}

fn column_widths(count: usize) -> Vec<usize> {
    match count {
        1 => vec![9600],
        2 => vec![5600, 4000],
        3 => vec![4800, 2400, 2400],
        4 => vec![3600, 2000, 2000, 2000],
        _ => {
            // Give the label column twice the share of a numeric column.
            let numeric = 9600 / (count + 1);
            let mut widths = vec![numeric; count];
            widths[0] = 9600 - numeric * (count - 1);
            widths
        }
    }
}

fn table_dyn(header: Option<&Vec<String>>, rows: &[Vec<String>]) -> Table {
    let n = header.map(|h| h.len()).or_else(|| rows.first().map(|r| r.len())).unwrap_or(2).max(1);
    let widths = column_widths(n);
    let mk_row = |cells: &[String], bold: bool| TableRow::new(cells.iter().enumerate().map(|(i, c)| {
        let mut r = text(c).size(18);
        if bold { r = r.bold(); }
        let mut p = Paragraph::new().add_run(r);
        if i > 0 { p = p.align(AlignmentType::Right); }
        TableCell::new().add_paragraph(p).width(widths[i.min(n - 1)], WidthType::Dxa)
    }).collect()).cant_split();
    let mut t: Vec<TableRow> = vec![];
    if let Some(h) = header { t.push(mk_row(h, true)); }
    for r in rows { t.push(mk_row(r, false)); }
    Table::new(t).set_grid(widths.clone()).width(9600, WidthType::Dxa)
}

pub fn render(v: &View) -> Result<Vec<u8>, String> {
    let s = &v.s;
    let slides = v.report_type == crate::ReportType::Presentation;
    let width = if slides { 7_800_000 } else { 6_000_000 }; // ≈ 16.7 cm, or 21.7 cm on a landscape page
    let teal = v.brand.as_ref().and_then(|b| b.primary.as_deref()).map_or(TEAL.to_string(), |c| c.trim_start_matches('#').to_uppercase());
    let mut doc = Docx::new();
    if slides { doc = doc.page_size(16838, 11906).page_orient(PageOrientationType::Landscape); }
    if let Some(brand) = &v.brand {
        if let Some((bytes, _)) = &v.logo {
            if let Ok(pic) = std::panic::catch_unwind(|| Pic::new(bytes)) {
                let height = 600_000u32;
                let (w, h) = (pic.size.0.max(1), pic.size.1.max(1));
                doc = doc.add_paragraph(Paragraph::new().add_run(Run::new().add_image(pic.size((f64::from(height) * f64::from(w) / f64::from(h)) as u32, height))));
            }
        }
        for line in [&brand.company_name, &brand.company_address, &brand.company_contact].into_iter().filter(|t| !t.is_empty()) {
            doc = doc.add_paragraph(para(line));
        }
    }
    doc = doc
        .add_paragraph(Paragraph::new().add_run(text("SOLARCRAFT").size(18).bold().color(TEAL)))
        .add_paragraph(Paragraph::new().add_run(text(&v.title).size(44).bold()))
        .add_paragraph(Paragraph::new().add_run(text(&v.project_name).size(28).color(MUTED)))
        .add_paragraph(para(&format!("{}: {} — {}", s["prepared_for"], v.customer.name, v.customer.address)))
        .add_paragraph(para(&format!("{}: {} · {}", s["date"], v.date, v.designer)));
    let kpis: Vec<[String; 2]> = v.kpis.iter().map(|k| [k.label.clone(), format!("{} {}", k.value, k.unit)]).collect();
    doc = doc.add_table(table_of(None, &kpis));
    for (position, section) in v.contents.iter().enumerate() {
        let mut head = heading(&section.title, &teal);
        if slides && position > 0 { head = head.page_break_before(true); }
        doc = doc.add_paragraph(head);
        for block in &section.blocks {
            doc = match block {
                ContentBlock::Text { text } => doc.add_paragraph(para(text)),
                ContentBlock::Kpis { items } => {
                    let rows: Vec<[String; 2]> = items.iter().map(|k| [k.label.clone(), format!("{} {}", k.value, k.unit).trim().to_string()]).collect();
                    doc.add_table(table_of(None, &rows))
                }
                ContentBlock::Table { header, rows } =>
                    doc.add_table(table_dyn((!header.is_empty()).then_some(header), rows)),
                ContentBlock::Figure { index, caption, .. } => {
                    if !caption.is_empty() { doc = doc.add_paragraph(para(caption).keep_next(true)); }
                    doc.add_paragraph(image_para(v.figures.get(*index).ok_or("missing report figure")?, width)?)
                }
            };
        }
    }
    doc = doc.add_paragraph(Paragraph::new().add_run(text(&v.footer).size(16).color(MUTED)));
    let mut buf = std::io::Cursor::new(Vec::new());
    doc.build().pack(&mut buf).map_err(|e| e.to_string())?;
    Ok(buf.into_inner())
}

#[cfg(test)]
mod tests {
    use super::column_widths;

    #[test]
    fn fleet_and_island_report_tables_keep_all_columns_visible() {
        for count in [7, 8] {
            let widths = column_widths(count);
            assert_eq!(widths.len(), count);
            assert_eq!(widths.iter().sum::<usize>(), 9600);
            assert!(widths.iter().all(|&width| width > 0));
        }
    }
}
