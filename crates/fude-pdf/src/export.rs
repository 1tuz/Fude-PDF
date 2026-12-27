//! Output formats beyond plain PDF: compression, PDF/A-2 metadata, images to PDF,
//! Word and Excel export. The office formats are written directly as OOXML packages.
use std::io::{Cursor, Write};

use fude_core::Metadata;
use lopdf::{dictionary, Document, Object, ObjectId, Stream};

use crate::images::ImageSource;
use crate::textops::Glyph;
use crate::{n, PdfError, PdfResult};

// ----- compression ----------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CompressReport {
    pub before: usize,
    pub after: usize,
    pub images: usize,
    pub resized: usize,
}

/// Every image XObject reachable from the given pages.
fn page_images(doc: &Document, pages: &[ObjectId]) -> Vec<ObjectId> {
    let mut found = Vec::new();
    let mut seen = Vec::new();
    for page in pages {
        visit(doc, *page, &mut seen, &mut found, 0);
    }
    found
}

fn visit(doc: &Document, owner: ObjectId, seen: &mut Vec<ObjectId>, found: &mut Vec<ObjectId>, depth: usize) {
    if depth > 16 || seen.contains(&owner) {
        return;
    }
    seen.push(owner);
    let Some(resources) = crate::geom::resources_dict(doc, owner) else { return };
    let xobjects = match resources.get(b"XObject") {
        Ok(Object::Reference(id)) => doc.get_dictionary(*id).ok(),
        Ok(Object::Dictionary(dict)) => Some(dict),
        _ => None,
    };
    let Some(xobjects) = xobjects else { return };
    for (_, value) in xobjects.iter() {
        let Ok(id) = value.as_reference() else { continue };
        match doc.get_object(id) {
            Ok(Object::Stream(stream)) if stream.dict.get(b"Subtype").and_then(Object::as_name).is_ok_and(|s| s == b"Image") => {
                if !found.contains(&id) {
                    found.push(id);
                }
            }
            Ok(Object::Stream(stream)) if stream.dict.get(b"Subtype").and_then(Object::as_name).is_ok_and(|s| s == b"Form") => visit(doc, id, seen, found, depth + 1),
            _ => {}
        }
    }
}

fn image_bytes(doc: &Document, id: ObjectId) -> usize {
    doc.get_object(id).ok().and_then(|o| o.as_stream().ok()).map(|s| s.content.len()).unwrap_or(0)
}

fn page_width(doc: &Document, pages: &[ObjectId]) -> f32 {
    pages.iter().filter_map(|p| crate::geom::page_geom(doc, *p).ok()).map(|g| g.crop[2] - g.crop[0]).fold(0.0f32, f32::max)
}

/// Re-encodes large images as JPEG at `quality`, downsampling to `max_dpi` on the page.
/// The original streams are restored when the result is not smaller.
pub fn compress(doc: &mut Document, quality: u8, max_dpi: u32, pages: &[ObjectId]) -> PdfResult<CompressReport> {
    let images = page_images(doc, pages);
    let before: usize = images.iter().map(|id| image_bytes(doc, *id)).sum();
    let limit = (page_width(doc, pages) * max_dpi as f32 / 72.0).round().max(64.0) as u32;
    let mut backup: Vec<(ObjectId, Object)> = Vec::new();
    let mut resized = 0usize;
    for id in &images {
        let Ok(Object::Stream(stream)) = doc.get_object(*id) else { continue };
        let width = stream.dict.get(b"Width").and_then(Object::as_i64).unwrap_or(0) as u32;
        let height = stream.dict.get(b"Height").and_then(Object::as_i64).unwrap_or(0) as u32;
        if width == 0 || height == 0 || u64::from(width) * u64::from(height) > crate::images::MAX_IMAGE_PIXELS || stream.dict.has(b"Mask") || stream.dict.has(b"SMask") {
            continue;
        }
        let filters: Vec<Vec<u8>> = match stream.dict.get(b"Filter") {
            Ok(Object::Name(name)) => vec![name.clone()],
            Ok(Object::Array(items)) => items.iter().filter_map(|f| f.as_name().ok().map(|n| n.to_vec())).collect(),
            _ => Vec::new(),
        };
        // JPEG data is decoded by the image decoder; everything else must be raw samples.
        let rgb_image = if filters.first().is_some_and(|f| f == b"DCTDecode") && filters.len() == 1 {
            match image::load_from_memory(&stream.content) {
                Ok(image) => image.to_rgb8(),
                Err(_) => continue,
            }
        } else {
            let decoded = match stream.decompressed_content() {
                Ok(data) => data,
                Err(_) => continue,
            };
            let color_space = match stream.dict.get(b"ColorSpace") {
                Ok(Object::Name(name)) => Some(name.clone()),
                Ok(Object::Array(items)) => items.first().and_then(|f| f.as_name().ok()).map(|n| n.to_vec()),
                _ => None,
            };
            let channels = match color_space.as_deref() {
                Some(b"DeviceGray") => 1,
                Some(b"DeviceRGB") => 3,
                _ => continue,
            };
            if stream.dict.get(b"BitsPerComponent").and_then(Object::as_i64).unwrap_or(8) != 8 || stream.dict.has(b"Decode") || decoded.len() < (width * height) as usize * channels {
                continue;
            }
            let mut rgb: Vec<u8> = Vec::with_capacity(width as usize * height as usize * 3);
            if channels == 1 {
                for byte in &decoded[..(width * height) as usize] {
                    rgb.extend_from_slice(&[*byte, *byte, *byte]);
                }
            } else {
                rgb.extend_from_slice(&decoded[..(width * height * 3) as usize]);
            }
            match image::RgbImage::from_raw(width, height, rgb) {
                Some(image) => image,
                None => continue,
            }
        };
        backup.push((*id, doc.get_object(*id).cloned().unwrap_or(Object::Null)));
        let scale = if width > limit { limit as f32 / width as f32 } else { 1.0 };
        let (target_width, target_height) = ((width as f32 * scale).round().max(1.0) as u32, (height as f32 * scale).round().max(1.0) as u32);
        let resized_image = if scale < 1.0 {
            resized += 1;
            image::imageops::resize(&rgb_image, target_width, target_height, image::imageops::FilterType::Triangle)
        } else {
            rgb_image
        };
        let mut jpeg = Vec::new();
        let mut cursor = Cursor::new(&mut jpeg);
        let mut encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut cursor, quality.clamp(10, 100));
        encoder.encode_image(&resized_image).map_err(|_| PdfError::new("badImage", "Не удалось сжать изображение"))?;
        let Object::Stream(object) = doc.get_object_mut(*id)? else { continue };
        let mut dict = object.dict.clone();
        for key in [b"Filter".as_slice(), b"DecodeParms", b"SMask", b"Decode"] {
            dict.remove(key);
        }
        dict.set("Filter", "DCTDecode");
        dict.set("ColorSpace", "DeviceRGB");
        dict.set("Width", target_width as i64);
        dict.set("Height", target_height as i64);
        *object = Stream::new(dict, jpeg);
    }
    let after: usize = images.iter().map(|id| image_bytes(doc, *id)).sum();
    if after >= before {
        for (id, object) in backup {
            doc.objects.insert(id, object);
        }
        return Ok(CompressReport { before, after: before, images: images.len(), resized: 0 });
    }
    Ok(CompressReport { before, after, images: images.len(), resized })
}

// ----- PDF/A -----------------------------------------------------------------------------------

fn fixed(value: f32) -> [u8; 4] {
    ((value * 65536.0).round() as i32).to_be_bytes()
}

/// A minimal sRGB ICC v2 profile (parametric curves, D50), generated in code.
pub fn srgb_profile() -> Vec<u8> {
    fn xyz(x: f32, y: f32, z: f32) -> Vec<u8> {
        let mut out = b"XYZ ".to_vec();
        out.extend_from_slice(&[0; 4]);
        out.extend_from_slice(&fixed(x));
        out.extend_from_slice(&fixed(y));
        out.extend_from_slice(&fixed(z));
        out
    }
    fn curve() -> Vec<u8> {
        let mut out = b"para".to_vec();
        out.extend_from_slice(&[0; 4]);
        out.extend_from_slice(&3u16.to_be_bytes());
        for value in [2.4, 1.0 / 1.055, 0.055 / 1.055, 0.04045, 1.0 / 12.92] {
            out.extend_from_slice(&fixed(value));
        }
        out
    }
    fn text(tag: &[u8], value: &str) -> Vec<u8> {
        let mut out = tag.to_vec();
        out.extend_from_slice(&[0; 4]);
        out.extend_from_slice(&((value.len() + 1) as u32).to_be_bytes());
        out.extend_from_slice(value.as_bytes());
        out.push(0);
        if tag == b"desc" {
            out.extend_from_slice(&[0; 4]);
            out.extend_from_slice(&[0; 4]);
            out.extend_from_slice(&[0; 3]);
            out.extend_from_slice(&[0; 67]);
            out.push(0);
        }
        out
    }
    let tags: Vec<(&[u8], Vec<u8>)> = vec![
        (b"desc", text(b"desc", "sRGB IEC61966-2.1")),
        (b"cprt", text(b"text", "Fude PDF, no restrictions")),
        (b"wtpt", xyz(0.9505, 1.0, 1.0891)),
        (b"rXYZ", xyz(0.4360, 0.2225, 0.0139)),
        (b"gXYZ", xyz(0.3851, 0.7169, 0.0971)),
        (b"bXYZ", xyz(0.1431, 0.0606, 0.7141)),
        (b"rTRC", curve()),
        (b"gTRC", curve()),
        (b"bTRC", curve()),
    ];
    let header_size = 128 + 4 + 9 * 12;
    let mut offset = header_size;
    let mut table = Vec::new();
    let mut body = Vec::new();
    for (signature, data) in &tags {
        table.extend_from_slice(signature);
        table.extend_from_slice(&(offset as u32).to_be_bytes());
        table.extend_from_slice(&(data.len() as u32).to_be_bytes());
        body.extend_from_slice(data);
        let padded = (data.len() + 3) & !3;
        body.extend(std::iter::repeat_n(0u8, padded - data.len()));
        offset += padded;
    }
    let size = header_size + body.len();
    let mut out = vec![0u8; 128];
    out[0..4].copy_from_slice(&(size as u32).to_be_bytes());
    out[8..12].copy_from_slice(&0x0210_0000u32.to_be_bytes());
    out[12..16].copy_from_slice(b"mntr");
    out[16..20].copy_from_slice(b"RGB ");
    out[20..24].copy_from_slice(b"XYZ ");
    out[36..40].copy_from_slice(b"acsp");
    out[64..68].copy_from_slice(&[0; 4]);
    out[68..72].copy_from_slice(&[0x00, 0x00, 0xF6, 0xD6]);
    out[72..76].copy_from_slice(&[0x00, 0x01, 0x00, 0x00]);
    out[76..80].copy_from_slice(&[0x00, 0x00, 0xD3, 0x2D]);
    out.extend_from_slice(&9u32.to_be_bytes());
    out.extend_from_slice(&table);
    out.extend_from_slice(&body);
    out
}

fn pdfa_xmp(meta: &Metadata, now: Option<&str>, creator: Option<&str>) -> Vec<u8> {
    let escape = |s: &str| s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;");
    let bag = |tag: &str, value: Option<&str>| value.map(|v| format!("<{tag}><rdf:Bag><rdf:li>{}</rdf:li></rdf:Bag></{tag}>", escape(v))).unwrap_or_default();
    let date = |tag: &str, value: Option<&str>| value.map(|v| format!("<{tag}>{}</{tag}>", escape(v))).unwrap_or_default();
    format!(
        r#"<?xpacket begin="" id="W5M0MpCehiHzreSzNTczkc9d"?>
<x:xmpmeta xmlns:x="adobe:ns:meta/">
 <rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#">
  <rdf:Description rdf:about="" xmlns:dc="http://purl.org/dc/elements/1.1/">{}{}{}</rdf:Description>
  <rdf:Description rdf:about="" xmlns:pdf="http://ns.adobe.com/pdf/1.3/" xmlns:xmp="http://ns.adobe.com/xap/1.0/"><pdf:Producer>Fude PDF</pdf:Producer><pdf:PDFVersion>1.7</pdf:PDFVersion>{}{}</rdf:Description>
  <rdf:Description rdf:about="" xmlns:pdfaid="http://www.aiim.org/pdfa/ns/id/"><pdfaid:part>2</pdfaid:part><pdfaid:conformance>B</pdfaid:conformance></rdf:Description>
 </rdf:RDF>
</x:xmpmeta>
<?xpacket end="w"?>"#,
        bag("dc:title", meta.title.as_deref()),
        bag("dc:creator", meta.author.as_deref()),
        bag("dc:description", meta.subject.as_deref()),
        date("xmp:CreatorTool", creator),
        date("xmp:ModifyDate", now.or(meta.modified.as_deref()))
    )
    .into_bytes()
}

/// Adds what PDF/A-2 needs (output intent, XMP, no scripts) or explains what prevents it.
pub fn prepare_pdfa(doc: &mut Document, meta: &Metadata, now: Option<&str>, creator: Option<&str>) -> PdfResult<()> {
    if doc.encryption_state.is_some() || doc.trailer.has(b"Encrypt") {
        return Err(PdfError::new("pdfa", "Зашифрованный документ нельзя сохранить в архивном формате"));
    }
    let pages: Vec<ObjectId> = doc.page_iter().collect();
    let mut missing = Vec::new();
    for page in &pages {
        for font in crate::textops::unembedded_fonts(doc, *page) {
            if !missing.contains(&font) {
                missing.push(font);
            }
        }
    }
    if !missing.is_empty() {
        return Err(PdfError::new("pdfa", format!("Не все шрифты встроены в документ ({}), поэтому архивную копию сделать нельзя", missing.iter().take(3).cloned().collect::<Vec<_>>().join(", "))));
    }
    doc.version = "1.7".to_string();
    let catalog = doc.catalog_mut()?;
    for key in [b"OpenAction".as_slice(), b"AA", b"Names", b"AcroForm"] {
        if key != b"AcroForm" {
            catalog.remove(key);
        }
    }
    // Scripts and form actions are not allowed; interactive form fields are kept only without actions.
    for object in doc.objects.values_mut() {
        match object {
            Object::Dictionary(dict) => {
                dict.remove(b"AA");
                dict.remove(b"JS");
            }
            Object::Stream(stream) => {
                stream.dict.remove(b"AA");
            }
            _ => {}
        }
    }
    let profile = doc.add_object(Object::Stream(Stream::new(dictionary! { "N" => 3 }, srgb_profile())));
    let intent = doc.add_object(Object::Dictionary(dictionary! {
        "Type" => "OutputIntent",
        "S" => "GTS_PDFA1",
        "OutputConditionIdentifier" => Object::String(b"sRGB IEC61966-2.1".to_vec(), lopdf::StringFormat::Literal),
        "Info" => Object::String(b"sRGB IEC61966-2.1".to_vec(), lopdf::StringFormat::Literal),
        "DestOutputProfile" => profile,
    }));
    doc.catalog_mut()?.set("OutputIntents", Object::Array(vec![intent.into()]));
    let mut xmp = Stream::new(dictionary! { "Type" => "Metadata", "Subtype" => "XML" }, pdfa_xmp(meta, now, creator));
    xmp.compress()?;
    let xmp_id = doc.add_object(Object::Stream(xmp));
    doc.catalog_mut()?.set("Metadata", Object::Reference(xmp_id));
    Ok(())
}

// ----- identifiers and new documents ----------------------------------------------------------

/// Two 16-byte identifiers for the trailer, derived from `seed`.
pub fn ensure_id(doc: &mut Document, seed: &[u8]) {
    if doc.trailer.has(b"ID") {
        return;
    }
    let hash = |salt: u64| -> [u8; 16] {
        let mut state = salt ^ 0xcbf2_9ce4_8422_2325;
        for byte in seed.iter().chain(std::iter::once(&(seed.len() as u8))) {
            state ^= u64::from(*byte);
            state = state.wrapping_mul(0x1000_0000_01b3);
        }
        let mut out = [0u8; 16];
        out[..8].copy_from_slice(&state.to_be_bytes());
        let second = state.wrapping_mul(0x9E37_79B9_7F4A_7C15).rotate_left(29) ^ state;
        out[8..].copy_from_slice(&second.to_be_bytes());
        out
    };
    doc.trailer.set("ID", Object::Array(vec![Object::String(hash(1).to_vec(), lopdf::StringFormat::Literal), Object::String(hash(0x1234_5678).to_vec(), lopdf::StringFormat::Literal)]));
}

/// Page size for documents created from images.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum PageSize {
    Fit,
    A4,
    Letter,
}

/// Builds a new PDF with one image per page. JPEG data is copied unchanged.
pub fn images_to_pdf(images: &[ImageSource], size: PageSize, margin: f32) -> PdfResult<Vec<u8>> {
    if images.is_empty() {
        return Err(PdfError::new("badArgument", "Нет изображений для документа"));
    }
    let mut doc = Document::with_version("1.5");
    let pages_id = doc.new_object_id();
    let catalog_id = doc.new_object_id();
    let mut kids = Vec::new();
    for (index, source) in images.iter().enumerate() {
        let (page_width, page_height) = match size {
            PageSize::Fit => (source.width as f32 * 72.0 / 96.0, source.height as f32 * 72.0 / 96.0),
            PageSize::A4 => (595.28, 841.89),
            PageSize::Letter => (612.0, 792.0),
        };
        let (image_id, name) = crate::images::embed(&mut doc, source)?;
        let _ = index;
        let available = (page_width - 2.0 * margin, page_height - 2.0 * margin);
        let scale = (available.0 / source.width as f32).min(available.1 / source.height as f32);
        let (w, h) = (source.width as f32 * scale, source.height as f32 * scale);
        let (x, y) = ((page_width - w) / 2.0, (page_height - h) / 2.0);
        let content = format!("q {} 0 0 {} {} {} cm /{} Do Q\n", n(w), n(h), n(x), n(y), name);
        let mut stream = Stream::new(dictionary! {}, content.into_bytes());
        stream.compress()?;
        let content_id = doc.add_object(Object::Stream(stream));
        let page = doc.add_object(Object::Dictionary(dictionary! {
            "Type" => "Page",
            "Parent" => pages_id,
            "Contents" => content_id,
            "Resources" => Object::Dictionary(dictionary! { "XObject" => Object::Dictionary(dictionary! { name.as_bytes().to_vec() => image_id }) }),
            "MediaBox" => Object::Array(vec![0.into(), 0.into(), Object::Real(page_width as f64), Object::Real(page_height as f64)]),
        }));
        kids.push(Object::Reference(page));
    }
    doc.objects.insert(pages_id, Object::Dictionary(dictionary! { "Type" => "Pages", "Kids" => Object::Array(kids), "Count" => images.len() as i64 }));
    doc.objects.insert(catalog_id, Object::Dictionary(dictionary! { "Type" => "Catalog", "Pages" => pages_id }));
    doc.trailer.set("Root", catalog_id);
    let mut buffer = Vec::new();
    doc.save_to(&mut buffer)?;
    Ok(buffer)
}

// ----- Word and Excel -------------------------------------------------------------------------

/// Text grouped the way a reader sees it, used for Word and Excel export.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Blocks {
    pub width: f32,
    pub height: f32,
    pub blocks: Vec<Block>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Block {
    pub heading: u8,
    pub lines: Vec<Line>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Line {
    pub text: String,
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub size: f32,
}

fn glyph_run_text(glyphs: &[&Glyph]) -> String {
    let mut text = String::new();
    let mut previous: Option<&Glyph> = None;
    for glyph in glyphs {
        if let Some(previous) = previous {
            if glyph.x - previous.right > glyph.size * 0.2 {
                text.push(' ');
            }
        }
        text.push(glyph.ch);
        previous = Some(glyph);
    }
    text.trim().to_string()
}

/// Extract both visible text and searchable OCR, suppressing coincident duplicate glyphs.
fn reading_rows(glyphs: &[Glyph]) -> Vec<Vec<&Glyph>> {
    let mut sorted: Vec<&Glyph> = glyphs.iter().filter(|g| !g.ch.is_control()).collect();
    sorted.sort_by(|a, b| a.bottom.total_cmp(&b.bottom));
    let mut rows = Vec::new();
    let mut remaining = sorted.as_slice();
    while let Some(head) = remaining.first() {
        let tolerance = (head.size * 0.35).max(1.0);
        let end = remaining.partition_point(|g| g.bottom <= head.bottom + tolerance).max(1);
        let (candidates, rest) = remaining.split_at(end);
        remaining = rest;
        let visible: Vec<_> = candidates.iter().copied().filter(|g| !g.hidden && !g.ch.is_whitespace()).collect();
        let mut row: Vec<&Glyph> = candidates.iter().copied().filter(|g| {
            !g.hidden || !visible.iter().any(|v| {
                v.ch == g.ch && (v.right.min(g.right) - v.x.max(g.x)).max(0.0) >= (g.right - g.x).max(0.01) * 0.5
            })
        }).collect();
        row.sort_by(|a, b| a.x.total_cmp(&b.x));
        if !row.is_empty() { rows.push(row); }
    }
    rows
}

/// Groups glyphs into reading lines and paragraphs.
pub fn blocks(glyphs: &[Glyph], width: f32, height: f32) -> Blocks {
    let lines = reading_rows(glyphs);
    let mut laid: Vec<Line> = lines
        .iter()
        .map(|line| {
            let mut sorted = line.clone();
            sorted.sort_by(|a, b| a.x.partial_cmp(&b.x).unwrap_or(std::cmp::Ordering::Equal));
            Line { text: glyph_run_text(&sorted), x: sorted[0].x, y: sorted[0].top, width: sorted.last().map(|g| g.right).unwrap_or(sorted[0].right) - sorted[0].x, size: sorted.iter().map(|g| g.size).fold(0.0f32, f32::max) }
        })
        .collect();
    laid.sort_by(|a, b| a.y.partial_cmp(&b.y).unwrap_or(std::cmp::Ordering::Equal).then(a.x.partial_cmp(&b.x).unwrap_or(std::cmp::Ordering::Equal)));
    let median = if laid.is_empty() { 12.0 } else { { let mut sizes: Vec<f32> = laid.iter().map(|l| l.size).collect(); sizes.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal)); sizes[sizes.len() / 2] } };
    let mut blocks = Vec::new();
    let mut block: Vec<Line> = Vec::new();
    for line in laid {
        let continues = match block.last() {
            Some(previous) => (previous.y + previous.size * 1.9) >= line.y && (previous.x - line.x).abs() < previous.size * 3.0 && previous.size == line.size,
            None => false,
        };
        if !continues && !block.is_empty() {
            blocks.push(std::mem::take(&mut block));
        }
        block.push(line);
    }
    if !block.is_empty() {
        blocks.push(block);
    }
    Blocks { width, height, blocks: blocks.into_iter().map(|lines| { let heading = usize::from(lines.len() <= 2 && lines[0].size >= median * 1.25) as u8; Block { heading, lines } }).collect() }
}

fn zip_file<W: Write + std::io::Seek>(zip: &mut zip::ZipWriter<W>, name: &str, data: &[u8]) -> PdfResult<()> {
    zip.start_file(name, zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated)).map_err(|_| PdfError::new("io", "Не удалось собрать файл"))?;
    zip.write_all(data).map_err(|_| PdfError::new("io", "Не удалось собрать файл"))
}

fn xml_escape(text: &str) -> String {
    text.chars().filter(|c| matches!(*c, '\u{9}' | '\u{a}' | '\u{d}' | '\u{20}'..='\u{d7ff}' | '\u{e000}'..='\u{fffd}' | '\u{10000}'..='\u{10ffff}')).collect::<String>().replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

/// Word document: one paragraph per text block, headings styled by font size.
pub fn docx(pages: &[Blocks], title: Option<&str>) -> PdfResult<Vec<u8>> {
    let mut body = String::new();
    for (index, page) in pages.iter().enumerate() {
        if index > 0 {
            body.push_str(r#"<w:p><w:r><w:br w:type="page"/></w:r></w:p>"#);
        }
        for block in &page.blocks {
            let style = match block.heading {
                1 => r#"<w:pPr><w:pStyle w:val="Heading1"/></w:pPr>"#,
                _ => "",
            };
            body.push_str(&format!("<w:p>{style}"));
            for (line_index, line) in block.lines.iter().enumerate() {
                if line_index > 0 {
                    body.push_str("<w:r><w:br/></w:r>");
                }
                let size = (line.size * 2.0).round().max(8.0) as u32;
                body.push_str(&format!(r#"<w:r><w:rPr><w:sz w:val="{size}"/></w:rPr><w:t xml:space="preserve">{}</w:t></w:r>"#, xml_escape(&line.text)));
            }
            body.push_str("</w:p>");
        }
    }
    let page_size = pages.first().map(|p| (p.width, p.height)).unwrap_or((595.0, 842.0));
    let document = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body>{body}<w:sectPr><w:pgSz w:w="{}" w:h="{}"{}/></w:sectPr></w:body></w:document>"#,
        (page_size.0 * 20.0).round() as u32,
        (page_size.1 * 20.0).round() as u32,
        if page_size.0 > page_size.1 { r#" w:orient="landscape""# } else { "" }
    );
    let styles = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:styles xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:style w:type="paragraph" w:default="1" w:styleId="Normal"><w:name w:val="Normal"/></w:style><w:style w:type="paragraph" w:styleId="Heading1"><w:name w:val="heading 1"/><w:basedOn w:val="Normal"/><w:pPr><w:outlineLvl w:val="0"/></w:pPr><w:rPr><w:b/></w:rPr></w:style></w:styles>"#;
    let core = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<cp:coreProperties xmlns:cp="http://schemas.openxmlformats.org/package/2006/metadata/core-properties" xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:title>{}</dc:title><dc:creator>Fude PDF</dc:creator></cp:coreProperties>"#,
        xml_escape(title.unwrap_or(""))
    );
    let mut buffer = Cursor::new(Vec::new());
    let mut zip = zip::ZipWriter::new(&mut buffer);
    zip_file(&mut zip, "[Content_Types].xml", br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/><Override PartName="/word/styles.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.styles+xml"/><Override PartName="/docProps/core.xml" ContentType="application/vnd.openxmlformats-package.core-properties+xml"/></Types>"#)?;
    zip_file(&mut zip, "_rels/.rels", br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/><Relationship Id="rId2" Type="http://schemas.openxmlformats.org/package/2006/relationships/metadata/core-properties" Target="docProps/core.xml"/></Relationships>"#)?;
    zip_file(&mut zip, "word/_rels/document.xml.rels", br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/></Relationships>"#)?;
    zip_file(&mut zip, "word/document.xml", document.as_bytes())?;
    zip_file(&mut zip, "word/styles.xml", styles.as_bytes())?;
    zip_file(&mut zip, "docProps/core.xml", core.as_bytes())?;
    zip.finish().map_err(|_| PdfError::new("io", "Не удалось собрать файл"))?;
    Ok(buffer.into_inner())
}

/// Keep large horizontal gaps as cell boundaries. Word paragraph grouping
/// loses these gaps and can also fold consecutive table rows into one block.
pub fn table_blocks(glyphs: &[Glyph], width: f32, height: f32) -> Blocks {
    let mut blocks = Vec::new();
    for row in reading_rows(glyphs) {
        if row.iter().all(|g| g.ch.is_whitespace()) { continue; }
        let mut lines = Vec::new();
        let mut start = 0;
        for i in 1..=row.len() {
            let prev = row[i - 1];
            if i < row.len() && row[i].x - prev.right < prev.size.max(row[i].size) * 1.25 {
                continue;
            }
            let first = row[start];
            lines.push(Line {
                text: glyph_run_text(&row[start..i]),
                x: first.x, y: first.top, width: prev.right - first.x, size: first.size,
            });
            start = i;
        }
        blocks.push(Block { heading: 0, lines });
    }
    Blocks { width, height, blocks }
}

/// One sheet per page: lines that line up in columns become table cells.
pub fn xlsx(pages: &[Blocks]) -> PdfResult<Vec<u8>> {
    let mut sheets = String::new();
    let mut sheet_files = Vec::new();
    for (index, page) in pages.iter().enumerate() {
        // A missing value must not shift later cells to the left. Only
        // multi-cell rows define columns so paragraph indents do not create them.
        let mut starts: Vec<f32> = page.blocks.iter()
            .filter(|row| row.lines.len() > 1)
            .flat_map(|row| row.lines.iter().map(|line| line.x))
            .collect();
        starts.sort_by(f32::total_cmp);
        starts.dedup_by(|a, b| (*a - *b).abs() < 6.0);
        let mut rows = String::new();
        for (row, block) in page.blocks.iter().enumerate() {
            let mut cells = String::new();
            let mut next = 0;
            for line in &block.lines {
                let pos = starts.partition_point(|x| *x < line.x - 6.0);
                let aligned = starts.get(pos).is_some_and(|x| (*x - line.x).abs() <= 6.0);
                let column = if aligned { pos.max(next) } else { next };
                next = column + 1;
                let letter = column_letter(column);
                let text = line.text.trim();
                let unsigned = text.strip_prefix('-').unwrap_or(text);
                let parts: Vec<_> = unsigned.split('.').collect();
                let number = parts.len() <= 2 && !parts[0].is_empty()
                    && parts.iter().all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()))
                    && !(parts[0].len() > 1 && parts[0].starts_with('0'))
                    && unsigned.bytes().filter(u8::is_ascii_digit).count() <= 15;
                if number {
                    cells.push_str(&format!(r#"<c r="{}{}"><v>{}</v></c>"#, letter, row + 1, text));
                } else {
                    cells.push_str(&format!(r#"<c r="{}{}" t="inlineStr"><is><t xml:space="preserve">{}</t></is></c>"#, letter, row + 1, xml_escape(&line.text)));
                }
            }
            rows.push_str(&format!("<row r=\"{}\">{cells}</row>", row + 1));
        }
        let name = format!("Лист{}", index + 1);
        sheets.push_str(&format!(r#"<sheet name="{}" sheetId="{}" r:id="rId{}"/>"#, name, index + 1, index + 1));
        sheet_files.push(format!(
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><sheetData>{rows}</sheetData></worksheet>"#
        ));
    }
    let mut rels = String::new();
    for index in 1..=sheet_files.len() {
        rels.push_str(&format!(r#"<Relationship Id="rId{index}" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet{index}.xml"/>"#));
    }
    let mut buffer = Cursor::new(Vec::new());
    let mut zip = zip::ZipWriter::new(&mut buffer);
    let sheet_types: String = (1..=sheet_files.len()).map(|index| format!(r#"<Override PartName="/xl/worksheets/sheet{index}.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml"/>"#)).collect();
    let content_types = format!(r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Override PartName="/xl/workbook.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml"/>{sheet_types}</Types>"#);
    zip_file(&mut zip, "[Content_Types].xml", content_types.as_bytes())?;
    zip_file(&mut zip, "_rels/.rels", br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="xl/workbook.xml"/></Relationships>"#)?;
    zip_file(&mut zip, "xl/workbook.xml", format!(r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><sheets>{sheets}</sheets></workbook>"#).as_bytes())?;
    zip_file(&mut zip, "xl/_rels/workbook.xml.rels", format!(r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">{rels}</Relationships>"#).as_bytes())?;
    for (index, sheet) in sheet_files.iter().enumerate() {
        let mut types = String::new();
        let _ = &mut types;
        zip_file(&mut zip, &format!("xl/worksheets/sheet{}.xml", index + 1), sheet.as_bytes())?;
        let _ = types;
    }
    zip.finish().map_err(|_| PdfError::new("io", "Не удалось собрать файл"))?;
    Ok(buffer.into_inner())
}

fn column_letter(index: usize) -> String {
    let mut name = String::new();
    let mut value = index;
    loop {
        name.insert(0, (b'A' + (value % 26) as u8) as char);
        if value < 26 {
            break;
        }
        value = value / 26 - 1;
    }
    name
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_are_derived_from_the_seed() {
        let mut doc = Document::with_version("1.5");
        ensure_id(&mut doc, b"seed");
        let ids = doc.trailer.get(b"ID").unwrap().as_array().unwrap().clone();
        assert_eq!(ids.len(), 2);
        let before = format!("{ids:?}");
        ensure_id(&mut doc, b"other");
        assert_eq!(format!("{ids:?}"), before, "an existing ID is kept");
    }

    #[test]
    fn srgb_profile_is_a_valid_icc_layout() {
        let profile = srgb_profile();
        let size = u32::from_be_bytes(profile[0..4].try_into().unwrap()) as usize;
        assert_eq!(size, profile.len());
        assert_eq!(&profile[36..40], b"acsp");
        assert_eq!(&profile[16..20], b"RGB ");
        let count = u32::from_be_bytes(profile[128..132].try_into().unwrap());
        assert_eq!(count, 9);
        for index in 0..count as usize {
            let entry = 132 + index * 12;
            let offset = u32::from_be_bytes(profile[entry + 4..entry + 8].try_into().unwrap()) as usize;
            let length = u32::from_be_bytes(profile[entry + 8..entry + 12].try_into().unwrap()) as usize;
            let kind = match &profile[entry..entry + 4] {
                b"cprt" => &b"text"[..],
                b"wtpt" | b"rXYZ" | b"gXYZ" | b"bXYZ" => &b"XYZ "[..],
                b"rTRC" | b"gTRC" | b"bTRC" => &b"para"[..],
                _ => &profile[entry..entry + 4],
            };
            assert_eq!(&profile[offset..offset + 4], kind, "tag data starts with its type signature");
            assert!(offset + length <= size);
        }
    }

    #[test]
    fn images_become_pages() {
        let image = image::RgbImage::from_pixel(40, 30, image::Rgb([10, 20, 30]));
        let mut png = Vec::new();
        image.write_to(&mut Cursor::new(&mut png), image::ImageFormat::Png).unwrap();
        let source = crate::images::load(png).unwrap();
        let pdf = images_to_pdf(&[source], PageSize::A4, 36.0).unwrap();
        let doc = Document::load_mem(&pdf).unwrap();
        assert_eq!(doc.get_pages().len(), 1);
    }

    #[test]
    fn word_and_excel_files_open_as_packages() {
        let heading = Block { heading: 1, lines: vec![Line { text: "Заголовок".into(), x: 50.0, y: 50.0, width: 200.0, size: 24.0 }] };
        let table = Block {
            heading: 0,
            lines: vec![Line { text: "Строка".into(), x: 50.0, y: 100.0, width: 80.0, size: 12.0 }, Line { text: "150".into(), x: 300.0, y: 100.0, width: 30.0, size: 12.0 }],
        };
        let pages = [Blocks { width: 595.0, height: 842.0, blocks: vec![heading, table] }];
        let file = docx(&pages, Some("Тест")).unwrap();
        let mut archive = zip::ZipArchive::new(Cursor::new(file)).unwrap();
        let mut document = String::new();
        std::io::Read::read_to_string(&mut archive.by_name("word/document.xml").unwrap(), &mut document).unwrap();
        assert!(document.contains("Заголовок") && document.contains("<w:br/>"));
        let file = xlsx(&pages).unwrap();
        let mut archive = zip::ZipArchive::new(Cursor::new(file)).unwrap();
        let mut content_types = String::new();
        std::io::Read::read_to_string(&mut archive.by_name("[Content_Types].xml").unwrap(), &mut content_types).unwrap();
        assert!(content_types.contains("application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml"));
        let mut sheet = String::new();
        std::io::Read::read_to_string(&mut archive.by_name("xl/worksheets/sheet1.xml").unwrap(), &mut sheet).unwrap();
        assert!(sheet.contains(r#"<c r="B2"><v>150</v></c>"#));
        let codes = [Blocks { width: 100.0, height: 100.0, blocks: vec![Block { heading: 0, lines: vec![Line { text: "001".into(), x: 10.0, y: 10.0, width: 20.0, size: 12.0 }] }] }];
        let mut archive = zip::ZipArchive::new(Cursor::new(xlsx(&codes).unwrap())).unwrap();
        let mut sheet = String::new();
        std::io::Read::read_to_string(&mut archive.by_name("xl/worksheets/sheet1.xml").unwrap(), &mut sheet).unwrap();
        assert!(sheet.contains(r#"t="inlineStr""#) && sheet.contains(">001<"));
        assert_eq!(column_letter(27), "AB");
    }
}
