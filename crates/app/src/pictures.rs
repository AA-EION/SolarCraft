// SPDX-License-Identifier: GPL-3.0-or-later
//! Pictures attached to the project for the "Pictures" section of the extended and
//! planner reports. The image bytes live in the project file's blob store (like the
//! PhotoPlan photographs); the project lists them in `report.pictures` with a caption.
use crate::{e, open, save, Result};
use base64::{engine::general_purpose::STANDARD, Engine};
use image::{DynamicImage, ImageDecoder, ImageFormat, ImageReader};
use serde_json::{json, Value};
use solarcraft_model::report::{ReportPicture, MAX_PICTURES};
use std::io::{Cursor, Read};
use std::path::Path;

const MAX_SOURCE_BYTES: u64 = 32 * 1024 * 1024;
/// Longest side kept in the project; larger photographs are scaled down.
const MAX_SIDE: u32 = 2400;
const MAX_CAPTION: usize = 300;

fn bad(message: impl std::fmt::Display) -> crate::AppError { e("INVALID_ARGUMENT", message) }

/// Decode a PNG or JPEG, apply its EXIF orientation, limit its size and encode it again
/// (JPEG stays JPEG, PNG stays PNG), so the report renderers need no orientation handling.
fn normalise(bytes: &[u8]) -> Result<(Vec<u8>, &'static str, u32, u32)> {
    let mut reader = ImageReader::new(Cursor::new(bytes)).with_guessed_format().map_err(bad)?;
    let (format, mime) = match reader.format() {
        Some(ImageFormat::Jpeg) => (ImageFormat::Jpeg, "image/jpeg"),
        Some(ImageFormat::Png) => (ImageFormat::Png, "image/png"),
        _ => return Err(bad("Select a PNG or JPEG image.")),
    };
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(12_000);
    limits.max_image_height = Some(12_000);
    limits.max_alloc = Some(256 * 1024 * 1024);
    reader.limits(limits);
    let mut decoder = reader.into_decoder().map_err(bad)?;
    let orientation = decoder.orientation().map_err(bad)?;
    let mut image = DynamicImage::from_decoder(decoder).map_err(bad)?;
    image.apply_orientation(orientation);
    if image.width() > MAX_SIDE || image.height() > MAX_SIDE { image = image.thumbnail(MAX_SIDE, MAX_SIDE); }
    let (width, height) = (image.width(), image.height());
    let mut out = Cursor::new(Vec::new());
    match format {
        ImageFormat::Jpeg => image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 88).encode_image(&DynamicImage::ImageRgb8(image.to_rgb8())).map_err(bad)?,
        _ => image.write_to(&mut out, ImageFormat::Png).map_err(bad)?,
    }
    Ok((out.into_inner(), mime, width, height))
}

fn clean_caption(params: &Value) -> Result<Option<String>> {
    match params.get("caption") {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(text)) => {
            let text = text.trim();
            if text.chars().count() > MAX_CAPTION { return Err(bad(format!("Use a caption of at most {MAX_CAPTION} characters."))); }
            Ok(Some(text.to_string()))
        }
        Some(_) => Err(bad("caption must be text")),
    }
}

fn listing(pictures: &[ReportPicture]) -> Value { json!({"pictures": pictures, "max": MAX_PICTURES}) }

/// `report_picture_add {file, source, caption?, position?}`.
pub fn add(path: &Path, params: &Value) -> Result<Value> {
    let source = params.get("source").and_then(Value::as_str).ok_or_else(|| bad("missing parameter 'source'"))?;
    let caption = clean_caption(params)?.unwrap_or_default();
    let mut bytes = vec![];
    std::fs::File::open(source).map_err(|x| e("FILE_READ", format!("{source}: {x}")))?.take(MAX_SOURCE_BYTES + 1)
        .read_to_end(&mut bytes).map_err(|x| e("FILE_READ", format!("{source}: {x}")))?;
    if bytes.len() as u64 > MAX_SOURCE_BYTES { return Err(bad("Select a PNG or JPEG under 32 MiB.")); }
    let (bytes, mime, width, height) = normalise(&bytes)?;
    let (mut store, mut project) = open(path)?;
    if project.report.pictures.len() >= MAX_PICTURES { return Err(e("PICTURE_LIMIT", format!("A project can carry up to {MAX_PICTURES} pictures."))); }
    let hash = store.put_blob("report-picture", mime, &bytes).map_err(|x| e("PROJECT_SAVE", x))?;
    let next = project.report.pictures.iter().filter_map(|p| p.id.strip_prefix("pic-").and_then(|n| n.parse::<u32>().ok())).max().unwrap_or(0) + 1;
    let picture = ReportPicture { id: format!("pic-{next}"), caption, hash, mime: mime.into(), width, height };
    let position = params.get("position").and_then(Value::as_u64).map_or(project.report.pictures.len(), |p| (p as usize).min(project.report.pictures.len()));
    project.report.pictures.insert(position, picture.clone());
    save(&mut store, &project, &format!("add picture {}", picture.id))?;
    let mut out = listing(&project.report.pictures);
    out["added"] = json!(picture);
    Ok(out)
}

/// `report_picture_update {file, id, caption?, position?}`: edit the caption or move the picture in the section.
pub fn update(path: &Path, params: &Value) -> Result<Value> {
    let id = params.get("id").and_then(Value::as_str).ok_or_else(|| bad("missing parameter 'id'"))?;
    let caption = clean_caption(params)?;
    let (mut store, mut project) = open(path)?;
    let list = &mut project.report.pictures;
    let index = list.iter().position(|p| p.id == id).ok_or_else(|| e("NOT_FOUND", format!("no picture '{id}'")))?;
    if let Some(caption) = caption { list[index].caption = caption; }
    if let Some(position) = params.get("position").and_then(Value::as_u64) {
        let picture = list.remove(index);
        list.insert((position as usize).min(list.len()), picture);
    }
    save(&mut store, &project, &format!("update picture {id}"))?;
    Ok(listing(&project.report.pictures))
}

/// `report_picture_remove {file, id}`.
pub fn remove(path: &Path, params: &Value) -> Result<Value> {
    let id = params.get("id").and_then(Value::as_str).ok_or_else(|| bad("missing parameter 'id'"))?;
    let (mut store, mut project) = open(path)?;
    let before = project.report.pictures.len();
    project.report.pictures.retain(|p| p.id != id);
    if project.report.pictures.len() == before { return Err(e("NOT_FOUND", format!("no picture '{id}'"))); }
    save(&mut store, &project, &format!("remove picture {id}"))?;
    Ok(listing(&project.report.pictures))
}

/// `report_picture_list {file, include_images?}`: the pictures, optionally with their bytes as base64 for previews.
pub fn list(path: &Path, params: &Value) -> Result<Value> {
    let (store, project) = open(path)?;
    let mut out = listing(&project.report.pictures);
    if params.get("include_images").and_then(Value::as_bool).unwrap_or(false) {
        for (slot, picture) in out["pictures"].as_array_mut().into_iter().flatten().zip(&project.report.pictures) {
            let bytes = store.get_blob(&picture.hash).map_err(|x| e("PROJECT_LOAD", x))?.ok_or_else(|| e("PICTURE_MISSING", format!("The image of {} is missing from the project file.", picture.id)))?;
            slot["base64"] = json!(STANDARD.encode(bytes));
        }
    }
    Ok(out)
}

/// Add the attached pictures to the report view.
pub(crate) fn report_figures(store: &solarcraft_store::Store, project: &solarcraft_model::Project, view: &mut solarcraft_report::View) -> Result<()> {
    for picture in &project.report.pictures {
        let bytes = store.get_blob(&picture.hash).map_err(|x| e("REPORT", x))?
            .ok_or_else(|| e("REPORT", format!("The image of {} is missing from the project file.", picture.id)))?;
        view.add_picture(picture.caption.clone(), solarcraft_report::picture_svg(&picture.mime, &bytes, picture.width, picture.height));
    }
    Ok(())
}
