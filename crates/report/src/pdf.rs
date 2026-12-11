// SPDX-License-Identifier: GPL-3.0-or-later
//! PDF rendering with an embedded Typst compiler. The world is fully in
//! memory: template, data and charts are virtual files; fonts are bundled
//! (Source Sans 3, OFL). No file system or network access during rendering.
use crate::View;
use typst::diag::{FileError, FileResult};
use typst::foundations::{Bytes, Datetime, Duration};
use typst_layout::PagedDocument;
use typst::syntax::{FileId, RootedPath, Source, VirtualPath, VirtualRoot};
use typst::text::{Font, FontBook};
use typst::utils::LazyHash;
use typst::{Library, LibraryExt, World};

const TEMPLATE: &str = include_str!("../templates/customer.typ");
const PRESENTATION: &str = include_str!("../templates/presentation.typ");

struct ReportWorld { template: &'static str, library: LazyHash<Library>, book: LazyHash<FontBook>, fonts: Vec<Font>, main: FileId, files: Vec<(FileId, Bytes)>, today: Datetime }

fn id(path: &str) -> FileId { RootedPath::new(VirtualRoot::Project, VirtualPath::new(path).expect("valid virtual path")).intern() }

impl World for ReportWorld {
    fn library(&self) -> &LazyHash<Library> { &self.library }
    fn book(&self) -> &LazyHash<FontBook> { &self.book }
    fn main(&self) -> FileId { self.main }
    fn source(&self, fid: FileId) -> FileResult<Source> {
        if fid == self.main { return Ok(Source::new(fid, self.template.to_string())); }
        Err(FileError::NotSource)
    }
    fn file(&self, fid: FileId) -> FileResult<Bytes> {
        self.files.iter().find(|(f, _)| *f == fid).map(|(_, b)| b.clone()).ok_or_else(|| FileError::NotFound(fid.vpath().get_without_slash().into()))
    }
    fn font(&self, index: usize) -> Option<Font> { self.fonts.get(index).cloned() }
    fn today(&self, _offset: Option<Duration>) -> Option<Datetime> { Some(self.today) }
}

pub fn render(view: &View, date: (i32, u8, u8)) -> Result<Vec<u8>, String> {
    let fonts: Vec<Font> = crate::FONTS.iter().flat_map(|b| Font::iter(Bytes::new(b.to_vec()))).collect();
    let data = serde_json::to_vec(view).map_err(|e| e.to_string())?;
    let logo = view.logo.as_ref().map(|(bytes, ext)| (id(&format!("logo.{ext}")), Bytes::new(bytes.clone())));
    let world = ReportWorld {
        template: if view.report_type == crate::ReportType::Presentation { PRESENTATION } else { TEMPLATE },
        library: LazyHash::new(Library::default()),
        book: LazyHash::new(FontBook::from_fonts(&fonts)),
        fonts,
        main: id("main.typ"),
        files: view.figures.iter().enumerate().map(|(i, svg)| (id(&format!("figure-{i}.svg")), Bytes::new(svg.clone().into_bytes())))
            .chain([(id("data.json"), Bytes::new(data))]).chain(logo).collect(),
        today: Datetime::from_ymd(date.0, date.1, date.2).ok_or("invalid date")?,
    };
    let doc: PagedDocument = typst::compile(&world).output.map_err(|errs| errs.iter().map(|e| e.message.to_string()).collect::<Vec<_>>().join("; "))?;
    typst_pdf::pdf(&doc, &typst_pdf::PdfOptions::default()).map_err(|errs| errs.iter().map(|e| e.message.to_string()).collect::<Vec<_>>().join("; "))
}

const SINGLE_PAGE: &str = "#set page(paper: \"a4\", flipped: true, margin: 10mm)\n#align(center + horizon)[#image(\"figure-0.svg\", width: 100%, height: 100%, fit: \"contain\")]\n";

/// One landscape A4 page showing an SVG drawing (the stand-alone single-line diagram).
pub fn render_svg_page(svg: &str, date: (i32, u8, u8)) -> Result<Vec<u8>, String> {
    let fonts: Vec<Font> = crate::FONTS.iter().flat_map(|b| Font::iter(Bytes::new(b.to_vec()))).collect();
    let world = ReportWorld {
        template: SINGLE_PAGE,
        library: LazyHash::new(Library::default()),
        book: LazyHash::new(FontBook::from_fonts(&fonts)),
        fonts,
        main: id("main.typ"),
        files: vec![(id("figure-0.svg"), Bytes::new(svg.as_bytes().to_vec()))],
        today: Datetime::from_ymd(date.0, date.1, date.2).ok_or("invalid date")?,
    };
    let doc: PagedDocument = typst::compile(&world).output.map_err(|errs| errs.iter().map(|e| e.message.to_string()).collect::<Vec<_>>().join("; "))?;
    typst_pdf::pdf(&doc, &typst_pdf::PdfOptions::default()).map_err(|errs| errs.iter().map(|e| e.message.to_string()).collect::<Vec<_>>().join("; "))
}
