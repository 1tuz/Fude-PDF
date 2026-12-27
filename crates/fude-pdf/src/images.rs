//! Imported images (from files or the camera) and images embedded in a PDF.
//!
//! JPEG data is copied into the PDF unchanged. PNG and other formats are decoded and
//! written as deflate-compressed samples with a soft mask, so transparency survives.
use std::io::Write;

use image::{DynamicImage, GenericImageView, ImageFormat};
use lopdf::{dictionary, Object, ObjectId, Stream};

use crate::{n, PdfError, PdfResult};

pub const MAX_IMAGE_BYTES: usize = 40 * 1024 * 1024;
pub const MAX_IMAGE_PIXELS: u64 = 80_000_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    Jpeg,
    Png,
    Other,
}

#[derive(Clone, Debug)]
pub struct ImageSource {
    pub data: Vec<u8>,
    pub width: u32,
    pub height: u32,
    pub format: Format,
}

impl ImageSource {
    /// Natural size ratio `width / height`.
    pub fn aspect(&self) -> f32 {
        self.width as f32 / self.height.max(1) as f32
    }
}

fn sniff(data: &[u8]) -> Format {
    if data.starts_with(&[0xFF, 0xD8, 0xFF]) {
        Format::Jpeg
    } else if data.starts_with(b"\x89PNG\r\n\x1a\n") {
        Format::Png
    } else {
        Format::Other
    }
}

/// Dimensions and component count of a JPEG without decoding it.
fn jpeg_info(data: &[u8]) -> Option<(u32, u32, u8)> {
    let mut position = 2usize;
    while position + 4 <= data.len() {
        if data[position] != 0xFF {
            position += 1;
            continue;
        }
        let marker = data[position + 1];
        if marker == 0xD8 || (0xD0..=0xD7).contains(&marker) {
            position += 2;
            continue;
        }
        let length = u16::from_be_bytes([*data.get(position + 2)?, *data.get(position + 3)?]) as usize;
        if (0xC0..=0xCF).contains(&marker) && marker != 0xC4 && marker != 0xC8 && marker != 0xCC {
            return Some((u16::from_be_bytes([*data.get(position + 7)?, *data.get(position + 8)?]) as u32, u16::from_be_bytes([*data.get(position + 5)?, *data.get(position + 6)?]) as u32, *data.get(position + 9)?));
        }
        position += 2 + length;
    }
    None
}

/// Validates an image and records its size. The whole file is decoded once so that a
/// damaged image is reported here instead of when the PDF is saved.
pub fn load(data: Vec<u8>) -> PdfResult<ImageSource> {
    if data.len() > MAX_IMAGE_BYTES {
        return Err(PdfError::new("tooLarge", "Изображение больше 40 МБ"));
    }
    if data.is_empty() {
        return Err(PdfError::new("badImage", "Пустой файл изображения"));
    }
    let format = sniff(&data);
    if format == Format::Other {
        return Err(PdfError::new("badImage", "Поддерживаются только изображения JPEG и PNG"));
    }
    let decoded = image::load_from_memory(&data).map_err(|_| PdfError::new("badImage", "Не удалось прочитать изображение. Файл может быть повреждён"))?;
    let (width, height) = decoded.dimensions();
    if width == 0 || height == 0 || u64::from(width) * u64::from(height) > MAX_IMAGE_PIXELS {
        return Err(PdfError::new("tooLarge", "Слишком большое изображение (больше 80 мегапикселей)"));
    }
    Ok(ImageSource { data, width, height, format })
}

fn deflate(data: &[u8]) -> PdfResult<Vec<u8>> {
    let mut encoder = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
    encoder.write_all(data).map_err(|_| PdfError::new("io", "Не удалось сжать данные"))?;
    encoder.finish().map_err(|_| PdfError::new("io", "Не удалось сжать данные"))
}

/// Splits an RGBA buffer into RGB samples and a gray soft mask.
fn split_alpha(rgba: &[u8]) -> (Vec<u8>, Vec<u8>) {
    let mut rgb = Vec::with_capacity(rgba.len() / 4 * 3);
    let mut alpha = Vec::with_capacity(rgba.len() / 4);
    for pixel in rgba.chunks_exact(4) {
        rgb.extend_from_slice(&pixel[..3]);
        alpha.push(pixel[3]);
    }
    (rgb, alpha)
}

/// Embeds an image as an XObject; returns the stream object and its resource name.
pub fn embed(doc: &mut lopdf::Document, source: &ImageSource) -> PdfResult<(ObjectId, String)> {
    let name = format!("FudeIm{}", doc.max_id + 1);
    let id = match source.format {
        // JPEG with one or three components is stored as produced; anything else is decoded.
        Format::Jpeg if matches!(jpeg_info(&source.data), Some((_, _, 1 | 3))) => {
            let components = jpeg_info(&source.data).map(|(_, _, c)| c).unwrap_or(3);
            doc.add_object(Object::Stream(Stream::new(
                dictionary! {
                    "Type" => "XObject",
                    "Subtype" => "Image",
                    "Width" => source.width as i64,
                    "Height" => source.height as i64,
                    "ColorSpace" => if components == 1 { "DeviceGray" } else { "DeviceRGB" },
                    "BitsPerComponent" => 8,
                    "Filter" => "DCTDecode",
                },
                source.data.clone(),
            )))
        }
        format => {
            let decoded = image::load_from_memory(&source.data).map_err(|_| PdfError::new("badImage", "Не удалось прочитать изображение"))?;
            let (samples, color_space, smask) = if format == Format::Png && decoded.color().has_alpha() {
                let (rgb, alpha) = split_alpha(&decoded.to_rgba8().into_raw());
                (rgb, "DeviceRGB", Some(alpha))
            } else {
                match &decoded {
                    DynamicImage::ImageLuma8(gray) => (gray.as_raw().clone(), "DeviceGray", None),
                    other => (other.to_rgb8().into_raw(), "DeviceRGB", None),
                }
            };
            if samples.len() > 400 * 1024 * 1024 {
                return Err(PdfError::new("tooLarge", "Изображение слишком велико для вставки"));
            }
            let mut dict = dictionary! {
                "Type" => "XObject",
                "Subtype" => "Image",
                "Width" => source.width as i64,
                "Height" => source.height as i64,
                "ColorSpace" => color_space,
                "BitsPerComponent" => 8,
                "Filter" => "FlateDecode",
            };
            if let Some(alpha) = smask {
                let mask = doc.add_object(Object::Stream(Stream::new(
                    dictionary! {
                        "Type" => "XObject",
                        "Subtype" => "Image",
                        "Width" => source.width as i64,
                        "Height" => source.height as i64,
                        "ColorSpace" => "DeviceGray",
                        "BitsPerComponent" => 8,
                        "Filter" => "FlateDecode",
                    },
                    deflate(&alpha)?,
                )));
                dict.set("SMask", mask);
            }
            doc.add_object(Object::Stream(Stream::new(dict, deflate(&samples)?)))
        }
    };
    Ok((id, name))
}

/// Content that draws an image XObject into a unit box with its top-left at the origin
/// of a top-down coordinate system.
pub fn draw_command(resource: &str, x: f32, y: f32, width: f32, height: f32) -> String {
    format!("q {} 0 0 {} {} {} cm {} Do Q\n", n(width), n(-height), n(x), n(y + height), resource)
}

/// One image found on a page, ready for download.
#[derive(Clone, Debug, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExtractedImage {
    pub name: String,
    pub mime: &'static str,
    pub width: u32,
    pub height: u32,
    /// Encoded file bytes: JPEG as stored, everything else converted to PNG.
    pub data: Vec<u8>,
    pub converted: bool,
}

/// Collects the images referenced by a page, including those inside form XObjects.
/// Returns the images and the number of images whose compression could not be decoded
/// (CCITT fax, JPEG 2000, indexed colour).
pub fn extract(doc: &lopdf::Document, page: ObjectId) -> (Vec<ExtractedImage>, usize) {
    let mut found = Vec::new();
    let mut skipped = 0usize;
    visit(doc, page, &mut Vec::new(), &mut found, &mut skipped, 0);
    for (index, image) in found.iter_mut().enumerate() {
        image.name = format!("image-{}", index + 1);
    }
    (found, skipped)
}

fn visit(doc: &lopdf::Document, owner: ObjectId, visited: &mut Vec<ObjectId>, found: &mut Vec<ExtractedImage>, skipped: &mut usize, depth: usize) {
    if depth > 16 || visited.contains(&owner) {
        return;
    }
    visited.push(owner);
    let Some(resources) = crate::geom::resources_dict(doc, owner) else {
        return;
    };
    let xobjects = match resources.get(b"XObject") {
        Ok(Object::Reference(id)) => doc.get_dictionary(*id).ok(),
        Ok(Object::Dictionary(dict)) => Some(dict),
        _ => None,
    };
    let Some(xobjects) = xobjects else { return };
    for value in xobjects.iter().map(|(_, value)| value) {
        let Ok(id) = value.as_reference() else { continue };
        let Ok(Object::Stream(stream)) = doc.get_object(id) else { continue };
        match stream.dict.get(b"Subtype").and_then(Object::as_name).unwrap_or(b"") {
            b"Form" => visit(doc, id, visited, found, skipped, depth + 1),
            b"Image" => match convert(doc, stream) {
                Some(image) => found.push(image),
                None => *skipped += 1,
            },
            _ => {}
        }
    }
}

/// Converts a stored image to file bytes: JPEG stays as stored, 8-bit gray and RGB
/// images (with an optional soft mask) become PNG, other encodings are not supported.
fn convert(doc: &lopdf::Document, stream: &Stream) -> Option<ExtractedImage> {
    let width = stream.dict.get(b"Width").and_then(Object::as_i64).unwrap_or(0) as u32;
    let height = stream.dict.get(b"Height").and_then(Object::as_i64).unwrap_or(0) as u32;
    if width == 0 || height == 0 || u64::from(width) * u64::from(height) > MAX_IMAGE_PIXELS {
        return None;
    }
    let filters: Vec<&[u8]> = match stream.dict.get(b"Filter") {
        Ok(Object::Array(items)) => items.iter().filter_map(|i| i.as_name().ok()).collect(),
        Ok(Object::Name(name)) => vec![name.as_slice()],
        _ => Vec::new(),
    };
    if filters == [b"DCTDecode"] {
        let raw = stream.content.clone();
        if raw.starts_with(&[0xFF, 0xD8]) {
            return Some(ExtractedImage { name: String::new(), mime: "image/jpeg", width, height, data: raw.to_vec(), converted: false });
        }
    }
    if stream.dict.get(b"BitsPerComponent").and_then(Object::as_i64).unwrap_or(8) != 8 {
        return None;
    }
    let color_space = match stream.dict.get(b"ColorSpace") {
        Ok(Object::Name(name)) => Some(name.clone()),
        Ok(Object::Array(items)) => items.first().and_then(|f| f.as_name().ok()).map(|n| n.to_vec()),
        _ => None,
    };
    let decoded = stream.decompressed_content().ok()?;
    let base = match color_space.as_deref() {
        Some(b"DeviceGray" | b"CalGray") => {
            let take = (width * height) as usize;
            image::GrayImage::from_raw(width, height, decoded.get(..take)?.to_vec()).map(DynamicImage::ImageLuma8)
        }
        Some(b"DeviceRGB" | b"CalRGB") => {
            let take = (width * height * 3) as usize;
            image::RgbImage::from_raw(width, height, decoded.get(..take)?.to_vec()).map(DynamicImage::ImageRgb8)
        }
        _ => None,
    }?;
    let base = match stream.dict.get(b"SMask").and_then(Object::as_reference).ok().and_then(|id| doc.get_object(id).ok()).and_then(|o| o.as_stream().ok()) {
        Some(mask) if mask.decompressed_content().is_ok() => {
            let alpha = mask.decompressed_content().ok()?;
            if alpha.len() < (width * height) as usize {
                base
            } else {
                let rgba: Vec<u8> = base.to_rgba8().pixels().zip(alpha).map(|(pixel, a)| [pixel[0], pixel[1], pixel[2], a]).flatten().collect();
                image::RgbaImage::from_raw(width, height, rgba).map(DynamicImage::ImageRgba8).unwrap_or(base)
            }
        }
        _ => base,
    };
    let mut out = Vec::new();
    base.write_to(&mut std::io::Cursor::new(&mut out), ImageFormat::Png).ok()?;
    Some(ExtractedImage { name: String::new(), mime: "image/png", width, height, data: out, converted: true })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tiny_png() -> Vec<u8> {
        let image = image::RgbaImage::from_pixel(3, 2, image::Rgba([200, 100, 50, 128]));
        let mut out = Vec::new();
        image.write_to(&mut std::io::Cursor::new(&mut out), ImageFormat::Png).unwrap();
        out
    }

    #[test]
    fn load_reports_size_and_format() {
        let source = load(tiny_png()).unwrap();
        assert_eq!((source.width, source.height, source.format), (3, 2, Format::Png));
        assert_eq!(source.aspect(), 1.5);
        assert!(load(vec![1, 2, 3]).is_err());
    }

    #[test]
    fn embed_keeps_alpha_as_soft_mask() {
        let source = load(tiny_png()).unwrap();
        let mut doc = lopdf::Document::with_version("1.5");
        let (id, name) = embed(&mut doc, &source).unwrap();
        let Object::Stream(stream) = doc.get_object(id).unwrap() else { panic!() };
        assert!(stream.dict.has(b"SMask"));
        assert!(name.starts_with("FudeIm"));
        assert!(draw_command(&name, 1.0, 2.0, 30.0, 20.0).contains("30 0 0 -20 1 22 cm"));
    }
}
