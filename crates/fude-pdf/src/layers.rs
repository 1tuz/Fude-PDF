//! Writing model objects into a page: a content layer appended to the page content
//! (text, signatures, images, highlights, invisible OCR text) and standard annotations
//! (markups, shapes, freehand ink, notes, links).
//!
//! Everything is generated from the model each time a page is written, so updating or
//! removing an object never leaves stale bytes behind. Annotations carry `/NM (fude-N)`,
//! where `N` is the model object id; the session uses it to update them in place.
use std::collections::{BTreeMap, BTreeSet};

use fude_core::{Align, Ink, Kind, OcrLayer, Overlay, Rect, TextStyle};
use lopdf::{dictionary, Dictionary, Document, Object, ObjectId, Stream};

use crate::fonts::{self, Face, FontObjects};
use crate::images::{self, ImageSource};
use crate::{geom::PageGeom, n, rgb, PdfError, PdfResult};

const LAYER_MARK: &[u8] = b"% Fude PDF layer";

/// Objects shared by all pages of a document.
#[derive(Default)]
pub struct Resources {
    pub fonts: BTreeMap<Face, FontObjects>,
    pub loaded: BTreeMap<Face, std::sync::Arc<fonts::Font>>,
    /// ExtGState objects by opacity in percent.
    pub opacity: BTreeMap<u8, ObjectId>,
    /// ExtGState with `/BM /Multiply` for highlights.
    pub multiply: Option<ObjectId>,
    /// Embedded image XObjects by registry index.
    pub images: BTreeMap<u32, (ObjectId, String)>,
}

impl Resources {
    pub fn font(&mut self, doc: &mut Document, face: Face) -> PdfResult<&FontObjects> {
        if !self.fonts.contains_key(&face) {
            let objects = fonts::embed_font(doc, face, &*self.loaded_font(face)?)?;
            self.fonts.insert(face, objects);
        }
        Ok(&self.fonts[&face])
    }

    pub fn loaded_font(&mut self, face: Face) -> PdfResult<std::sync::Arc<fonts::Font>> {
        if !self.loaded.contains_key(&face) {
            let font = std::sync::Arc::new(fonts::Font::load(face)?);
            self.loaded.insert(face, font);
        }
        Ok(std::sync::Arc::clone(&self.loaded[&face]))
    }

    fn opacity(&mut self, doc: &mut Document, percent: u8) -> ObjectId {
        let percent = percent.min(100);
        if let Some(id) = self.opacity.get(&percent) {
            return *id;
        }
        let alpha = f64::from(percent) / 100.0;
        let id = doc.add_object(Object::Dictionary(dictionary! { "Type" => "ExtGState", "ca" => Object::Real(alpha), "CA" => Object::Real(alpha) }));
        self.opacity.insert(percent, id);
        id
    }

    fn multiply(&mut self, doc: &mut Document) -> ObjectId {
        if let Some(id) = self.multiply {
            return id;
        }
        let id = doc.add_object(Object::Dictionary(dictionary! { "Type" => "ExtGState", "BM" => "Multiply" }));
        self.multiply = Some(id);
        id
    }

    pub(crate) fn image(&mut self, doc: &mut Document, index: u32, source: &ImageSource) -> PdfResult<(String, ObjectId)> {
        if let Some((id, name)) = self.images.get(&index) {
            return Ok((name.clone(), *id));
        }
        let (id, name) = images::embed(doc, source)?;
        self.images.insert(index, (id, name.clone()));
        Ok((name, id))
    }
}

/// Resources of a built page that must be registered before use.
#[derive(Default)]
pub struct Refs {
    fonts: Vec<(String, ObjectId)>,
    states: Vec<(String, ObjectId)>,
    xobjects: Vec<(String, ObjectId)>,
}

fn push_unique(list: &mut Vec<(String, ObjectId)>, name: String, id: ObjectId) {
    if !list.iter().any(|(n, _)| *n == name) {
        list.push((name, id));
    }
}

fn state_ref(doc: &mut Document, res: &mut Resources, refs: &mut Refs, percent: u8) -> String {
    let name = format!("GSP{}", percent.min(100));
    let id = res.opacity(doc, percent);
    push_unique(&mut refs.states, name.clone(), id);
    format!("/{name} gs\n")
}

fn multiply_ref(doc: &mut Document, res: &mut Resources, refs: &mut Refs) -> String {
    let id = res.multiply(doc);
    push_unique(&mut refs.states, "GSMul".to_string(), id);
    "/GSMul gs\n".to_string()
}

fn resource_key_exists(object: &Object, key: &[u8], depth: usize) -> bool {
    if depth > 32 { return false; }
    match object {
        Object::Dictionary(dict) => dict.has(key) || dict.iter().any(|(_, value)| resource_key_exists(value, key, depth + 1)),
        Object::Stream(stream) => stream.dict.has(key) || stream.dict.iter().any(|(_, value)| resource_key_exists(value, key, depth + 1)),
        Object::Array(items) => items.iter().any(|item| resource_key_exists(item, key, depth + 1)),
        _ => false,
    }
}

fn font_ref(doc: &mut Document, res: &mut Resources, refs: &mut Refs, face: Face) -> PdfResult<(String, ObjectId)> {
    let objects = res.font(doc, face)?.clone();
    let name = fonts::resource_name(face);
    push_unique(&mut refs.fonts, name.clone(), objects.font);
    Ok((name, objects.font))
}

fn page_dict_mut(doc: &mut Document, page: ObjectId) -> PdfResult<&mut Dictionary> {
    doc.get_dictionary_mut(page).map_err(Into::into)
}

/// Adds or replaces a named resource of the page. The page gets its own copy of the
/// category table, so entries of pages sharing the original table are not affected.
pub fn set_resource(doc: &mut Document, page: ObjectId, category: &[u8], name: &[u8], value: Object) -> PdfResult<()> {
    let entry = {
        let dict = doc.get_dictionary_mut(page)?;
        if !dict.has(b"Resources") {
            dict.set("Resources", Dictionary::new());
        }
        dict.get_mut(b"Resources")?.clone()
    };
    let mut resources = match entry {
        Object::Dictionary(dict) => dict,
        Object::Reference(id) => doc.get_dictionary(id)?.clone(),
        _ => Dictionary::new(),
    };
    let mut table = match resources.get(category) {
        Ok(Object::Dictionary(dict)) => dict.clone(),
        Ok(Object::Reference(id)) => doc.get_dictionary(*id)?.clone(),
        _ => Dictionary::new(),
    };
    table.set(name.to_vec(), value);
    resources.set(category.to_vec(), Object::Dictionary(table));
    doc.get_dictionary_mut(page)?.set("Resources", Object::Dictionary(resources));
    Ok(())
}

/// The page's `/Annots` array, created when missing.
pub fn annots_array_mut(doc: &mut Document, page: ObjectId) -> PdfResult<&mut Vec<Object>> {
    // An indirect array is resolved after the page dictionary is released.
    let indirect = {
        let dict = page_dict_mut(doc, page)?;
        if !dict.has(b"Annots") {
            dict.set("Annots", Object::Array(Vec::new()));
        }
        match dict.get_mut(b"Annots")? {
            Object::Reference(id) => Some(*id),
            Object::Array(_) => None,
            other => {
                *other = Object::Array(Vec::new());
                None
            }
        }
    };
    match indirect {
        Some(id) => doc.get_object_mut(id)?.as_array_mut().map_err(Into::into),
        None => page_dict_mut(doc, page)?.get_mut(b"Annots")?.as_array_mut().map_err(Into::into),
    }
}

/// Writes the layer stream of a page after the existing content and returns its id.
/// Only `previous`, the layer this session wrote earlier, is replaced; layers that came
/// with the file stay, so nothing is lost when an exported copy is edited again.
/// Streams of the page content without `layer`.
fn content_without(doc: &Document, page: ObjectId, layer: Option<ObjectId>) -> PdfResult<Vec<ObjectId>> {
    let mut ids: Vec<ObjectId> = Vec::new();
    match doc.get_dictionary(page)?.get(b"Contents") {
        Ok(Object::Reference(id)) => ids.push(*id),
        Ok(Object::Array(items)) => ids.extend(items.iter().filter_map(|i| i.as_reference().ok())),
        _ => {}
    }
    if let Some(layer) = layer {
        ids.retain(|id| *id != layer);
    }
    Ok(ids)
}

fn set_contents(doc: &mut Document, page: ObjectId, ids: Vec<ObjectId>) -> PdfResult<()> {
    let dict = page_dict_mut(doc, page)?;
    match ids.len() {
        0 => {
            dict.remove(b"Contents");
        }
        1 => {
            dict.set("Contents", Object::Reference(ids[0]));
        }
        _ => {
            dict.set("Contents", Object::Array(ids.into_iter().map(Object::Reference).collect()));
        }
    }
    Ok(())
}

/// Detaches the layer from one page without deleting it: a copy of the page must not
/// share the layer of its original, both get their own on the next write.
pub(crate) fn drop_layer(doc: &mut Document, page: ObjectId, layer: ObjectId) -> PdfResult<()> {
    let ids = content_without(doc, page, Some(layer))?;
    set_contents(doc, page, ids)
}

pub(crate) fn set_layer_content(doc: &mut Document, page: ObjectId, content: Vec<u8>, previous: Option<ObjectId>) -> PdfResult<Option<ObjectId>> {
    let mut ids: Vec<ObjectId> = content_without(doc, page, previous)?;
    if let Some(previous) = previous {
        doc.objects.remove(&previous);
    }
    let has_ops = content.len() > LAYER_MARK.len() + 1;
    let mut layer = None;
    if has_ops {
        let mut stream = Stream::new(dictionary! {}, content);
        stream.compress()?;
        let id = doc.add_object(Object::Stream(stream));
        ids.push(id);
        layer = Some(id);
    }
    set_contents(doc, page, ids)?;
    Ok(layer)
}

/// Matrix that maps an object's top-down local frame onto page space.
fn frame_matrix(object: &Overlay) -> [f32; 6] {
    let radians = object.angle.to_radians();
    let (cos, sin) = (radians.cos(), radians.sin());
    let (cx, cy) = (object.x + object.w / 2.0, object.y + object.h / 2.0);
    [cos, sin, -sin, cos, cx - object.w / 2.0 * cos + object.h / 2.0 * sin, cy - object.w / 2.0 * sin - object.h / 2.0 * cos]
}

/// Maps a local point `(u, v)` of an object to page space.
fn local_to_page(object: &Overlay, u: f32, v: f32) -> (f32, f32) {
    let m = frame_matrix(object);
    (m[0] * u + m[2] * v + m[4], m[1] * u + m[3] * v + m[5])
}

fn matrix_command(m: [f32; 6]) -> String {
    format!("{} {} {} {} {} {} cm\n", n(m[0]), n(m[1]), n(m[2]), n(m[3]), n(m[4]), n(m[5]))
}

fn fill_command(color: &str) -> String {
    let [r, g, b] = rgb(color);
    format!("{} {} {} rg\n", n(r), n(g), n(b))
}

fn color_array(color: &str) -> Object {
    Object::Array(rgb(color).iter().map(|c| Object::Real((c * 1000.0).round() as f64 / 1000.0)).collect())
}

/// Bounds of handwritten strokes, with the pen padding used by the interface.
pub fn ink_bounds(lines: &[Vec<[f32; 2]>], width: f32) -> Rect {
    let mut left = f32::INFINITY;
    let mut top = f32::INFINITY;
    let mut right = f32::NEG_INFINITY;
    let mut bottom = f32::NEG_INFINITY;
    for point in lines.iter().flatten() {
        left = left.min(point[0]);
        top = top.min(point[1]);
        right = right.max(point[0]);
        bottom = bottom.max(point[1]);
    }
    let pad = width + 3.0;
    Rect { x: left - pad, y: top - pad, w: (right - left + 2.0 * pad).max(1.0), h: (bottom - top + 2.0 * pad).max(1.0) }
}

/// Smoothed stroke through the points (midpoint quadratic scheme of the interface).
fn stroke_path(lines: &[Vec<[f32; 2]>], width: f32, color: &str) -> String {
    let [r, g, b] = rgb(color);
    let mut out = format!("1 J 1 j {} w\n{} {} {} RG\n", n(width), n(r), n(g), n(b));
    for line in lines {
        let Some(first) = line.first() else { continue };
        out.push_str(&format!("{} {} m\n", n(first[0]), n(first[1])));
        if line.len() == 1 {
            out.push_str(&format!("{} {} l\n", n(first[0] + 0.01), n(first[1])));
        }
        for index in 1..line.len().saturating_sub(1) {
            let (a, c) = (line[index], line[index + 1]);
            let mid = [(a[0] + c[0]) / 2.0, (a[1] + c[1]) / 2.0];
            let start = if index == 1 { *first } else { [(line[index - 1][0] + a[0]) / 2.0, (line[index - 1][1] + a[1]) / 2.0] };
            out.push_str(&format!(
                "{} {} {} {} {} {} c\n",
                n(start[0] + 2.0 / 3.0 * (a[0] - start[0])),
                n(start[1] + 2.0 / 3.0 * (a[1] - start[1])),
                n(mid[0] + 2.0 / 3.0 * (a[0] - mid[0])),
                n(mid[1] + 2.0 / 3.0 * (a[1] - mid[1])),
                n(mid[0]),
                n(mid[1])
            ));
        }
        if let Some(last) = line.last() {
            out.push_str(&format!("{} {} l S\n", n(last[0]), n(last[1])));
        }
    }
    out
}

/// Fill and stroke commands for a shape whose path is already built.
fn shape_paint(style: &fude_core::ShapeStyle, fill: bool, stroke: bool) -> String {
    let mut out = String::new();
    if fill {
        out.push_str(&fill_command(&style.fill));
    }
    if stroke {
        out.push_str(&format!("{} {} {} RG {} w\n", n(rgb(&style.stroke)[0]), n(rgb(&style.stroke)[1]), n(rgb(&style.stroke)[2]), n(style.stroke_width)));
    }
    out.push_str(match (fill, stroke) {
        (true, true) => "B*\n",
        (true, false) => "f*\n",
        (false, true) => "S\n",
        _ => "n\n",
    });
    out
}

fn ellipse_command(x: f32, y: f32, w: f32, h: f32) -> String {
    let k = 0.5523;
    let (rx, ry) = (w / 2.0, h / 2.0);
    let (cx, cy) = (x + rx, y + ry);
    let (dx, dy) = (rx * k, ry * k);
    format!(
        "{} {} m\n{} {} {} {} {} {} c\n{} {} {} {} {} {} c\n{} {} {} {} {} {} c\n{} {} {} {} {} {} c\n",
        n(cx - rx), n(cy),
        n(cx - rx), n(cy + dy), n(cx - dx), n(cy + ry), n(cx), n(cy + ry),
        n(cx + dx), n(cy + ry), n(cx + rx), n(cy + dy), n(cx + rx), n(cy),
        n(cx + rx), n(cy - dy), n(cx + dx), n(cy - ry), n(cx), n(cy - ry),
        n(cx - dx), n(cy - ry), n(cx - rx), n(cy - dy), n(cx - rx), n(cy)
    )
}

/// Axis-aligned bounds of the rotated frame, in page units.
fn frame_bounds(object: &Overlay) -> Rect {
    let corners = [local_to_page(object, 0.0, 0.0), local_to_page(object, object.w, 0.0), local_to_page(object, 0.0, object.h), local_to_page(object, object.w, object.h)];
    let left = corners.iter().map(|c| c.0).fold(f32::INFINITY, f32::min);
    let top = corners.iter().map(|c| c.1).fold(f32::INFINITY, f32::min);
    let right = corners.iter().map(|c| c.0).fold(f32::NEG_INFINITY, f32::max);
    let bottom = corners.iter().map(|c| c.1).fold(f32::NEG_INFINITY, f32::max);
    Rect { x: left, y: top, w: right - left, h: bottom - top }
}

/// Text operators that draw a laid line, switching fonts where the glyphs come from
/// another face. The text position carries over between the runs.
fn show_line(doc: &mut Document, res: &mut Resources, refs: &mut Refs, line: &fonts::LaidLine, size: f32) -> PdfResult<String> {
    let mut out = String::new();
    for (face, bytes) in fonts::runs(line) {
        let (resource, _) = font_ref(doc, res, refs, face)?;
        out.push_str(&format!("/{resource} {} Tf {}Tj\n", n(size), fonts::hex_string(&bytes)));
    }
    Ok(out)
}

/// Face of a typed signature: the window that creates it previews the name in this serif face.
pub(crate) const SIGNATURE_FACE: Face = Face::Prata;

/// Text layout of a typed signature: the height fixes the size, the width stretches it.
fn typed_signature(font: &fonts::Font, fallback: Option<&fonts::Font>, name: &str, object: &Overlay) -> (f32, f32, fonts::TextLayout) {
    let size = object.h / (font.ascent - font.descent);
    let laid = fonts::layout(font, fallback, &TextStyle { text: name.trim().to_string(), size, ..Default::default() }, f32::INFINITY);
    let stretch = (object.w * 0.92 / laid.width.max(0.1)).clamp(0.05, 50.0);
    (size, stretch, laid)
}

/// Result of building a page: the layer stream content, the annotations to place, and
/// the names of resources the content refers to.
pub struct PageWrite {
    pub content: Vec<u8>,
    /// `(object id, annotation dictionary)`.
    pub annotations: Vec<(u32, Dictionary)>,
}

/// Generates the content layer and the annotations of one page.
pub fn build(doc: &mut Document, res: &mut Resources, geom: &PageGeom, objects: &[Overlay], ocr: Option<&OcrLayer>, image_sources: &[ImageSource], flatten: bool) -> PdfResult<(PageWrite, Refs)> {
    let mut refs = Refs::default();
    let mut ops = String::new();
    let mut annotations = Vec::new();
    let opacity = |object: &Overlay| object.opacity_fraction() * 100.0;

    for object in objects {
        match &object.kind {
            Kind::Text(style) => {
                let face = Face::for_style(style.font, style.bold);
                let font = res.loaded_font(face)?;
                let fallback = if face == Face::Manrope { None } else { Some(res.loaded_font(Face::Manrope)?) };
                let laid = fonts::layout(&font, fallback.as_deref(), style, object.w);
                ops.push_str("q\n");
                ops.push_str(&matrix_command(frame_matrix(object)));
                if object.opacity < 100 {
                    ops.push_str(&state_ref(doc, res, &mut refs, object.opacity));
                }
                ops.push_str(&fill_command(&object.color));
                ops.push_str("q 1 0 0 -1 0 0 cm\nBT\n");
                if style.tracking != 0.0 {
                    ops.push_str(&format!("{} Tc\n", n(style.tracking)));
                }
                let thickness = (style.size / 16.0).max(1.0);
                let mut decorations = String::new();
                for (index, line) in laid.lines.iter().enumerate() {
                    let x = match style.align {
                        Align::Left => 0.0,
                        Align::Center => (object.w - line.width) / 2.0,
                        Align::Right => object.w - line.width,
                    };
                    let baseline = laid.first_baseline + index as f32 * laid.line_height;
                    ops.push_str(&format!("1 0 {} 1 {} {} Tm\n", n(if style.italic { 0.2 } else { 0.0 }), n(x), n(-baseline)));
                    ops.push_str(&show_line(doc, res, &mut refs, line, style.size)?);
                    if style.underline {
                        decorations.push_str(&format!("{} {} {} {} re f\n", n(x), n(baseline + style.size * 0.18), n(line.width), n(thickness)));
                    }
                    if style.strike {
                        decorations.push_str(&format!("{} {} {} {} re f\n", n(x), n(baseline - style.size * 0.30 - thickness), n(line.width), n(thickness)));
                    }
                }
                ops.push_str("ET\nQ\n");
                ops.push_str(&decorations);
                ops.push_str("Q\n");
            }
            Kind::Signature(Ink::Drawn { lines, width }) => {
                let bounds = ink_bounds(lines, *width);
                ops.push_str("q\n");
                ops.push_str(&matrix_command(frame_matrix(object)));
                if object.opacity < 100 {
                    ops.push_str(&state_ref(doc, res, &mut refs, object.opacity));
                }
                let (sx, sy) = (object.w / bounds.w, object.h / bounds.h);
                ops.push_str(&matrix_command([sx, 0.0, 0.0, sy, -bounds.x * sx, -bounds.y * sy]));
                ops.push_str(&stroke_path(lines, *width, &object.color));
                ops.push_str("Q\n");
            }
            Kind::Signature(Ink::Typed { name }) => {
                // A typed name is set in the serif face, slanted like the preview of the signature window.
                let font = res.loaded_font(SIGNATURE_FACE)?;
                let fallback = Some(res.loaded_font(Face::Manrope)?);
                let (size, stretch, laid) = typed_signature(&font, fallback.as_deref(), name, object);
                let ascent = font.ascent;
                let Some(line) = laid.lines.first() else { continue };
                ops.push_str("q\n");
                ops.push_str(&matrix_command(frame_matrix(object)));
                if object.opacity < 100 {
                    ops.push_str(&state_ref(doc, res, &mut refs, object.opacity));
                }
                ops.push_str(&fill_command(&object.color));
                ops.push_str("q 1 0 0 -1 0 0 cm\nBT\n");
                ops.push_str(&format!("{} Tz\n", n(stretch * 100.0)));
                ops.push_str(&format!("1 0 0.2 1 0 {} Tm\n", n(-ascent * size)));
                ops.push_str(&show_line(doc, res, &mut refs, line, size)?);
                ops.push_str("ET\nQ\nQ\n");
            }
            Kind::Image(reference) => {
                let Some(source) = image_sources.get(reference.src as usize) else {
                    return Err(PdfError::new("missingImage", "Изображение не найдено. Добавьте его заново"));
                };
                let (name, id) = res.image(doc, reference.src, source)?;
                push_unique(&mut refs.xobjects, name.clone(), id);
                ops.push_str("q\n");
                ops.push_str(&matrix_command(frame_matrix(object)));
                if object.opacity < 100 {
                    ops.push_str(&state_ref(doc, res, &mut refs, object.opacity));
                }
                ops.push_str(&images::draw_command(&format!("/{name}"), 0.0, 0.0, object.w, object.h));
                ops.push_str("Q\n");
            }
            Kind::Highlight if flatten => {
                ops.push_str("q\n");
                ops.push_str(&matrix_command(frame_matrix(object)));
                ops.push_str(&multiply_ref(doc, res, &mut refs));
                if object.opacity < 100 {
                    ops.push_str(&state_ref(doc, res, &mut refs, object.opacity));
                }
                ops.push_str(&fill_command(&object.color));
                ops.push_str(&format!("0 0 {} {} re f\n", n(object.w), n(object.h)));
                ops.push_str("Q\n");
            }
            Kind::Square(style) | Kind::Circle(style) if flatten => {
                let circle = matches!(object.kind, Kind::Circle(_));
                let stroke = !style.stroke.eq_ignore_ascii_case("none") && style.stroke_width > 0.0;
                let fill = !style.fill.eq_ignore_ascii_case("none");
                ops.push_str("q\n");
                ops.push_str(&matrix_command(frame_matrix(object)));
                if object.opacity < 100 {
                    ops.push_str(&state_ref(doc, res, &mut refs, object.opacity));
                }
                if circle {
                    ops.push_str(&ellipse_command(0.0, 0.0, object.w, object.h));
                } else {
                    ops.push_str(&format!("0 0 {} {} re\n", n(object.w), n(object.h)));
                }
                ops.push_str(&shape_paint(style, fill, stroke));
                ops.push_str("Q\n");
            }
            Kind::Underline | Kind::StrikeOut if flatten => {
                let thin = object.h.min(3.0).max(1.0);
                let top = if matches!(object.kind, Kind::Underline) { object.h - thin } else { object.h / 2.0 - thin / 2.0 };
                ops.push_str("q\n");
                ops.push_str(&matrix_command(frame_matrix(object)));
                if object.opacity < 100 {
                    ops.push_str(&state_ref(doc, res, &mut refs, object.opacity));
                }
                ops.push_str(&fill_command(&object.color));
                ops.push_str(&format!("0 {} {} {} re f\n", n(top), n(object.w), n(thin)));
                ops.push_str("Q\n");
            }
            Kind::Ink(drawing) if flatten => {
                ops.push_str("q\n");
                ops.push_str(&matrix_command(frame_matrix(object)));
                if object.opacity < 100 {
                    ops.push_str(&state_ref(doc, res, &mut refs, object.opacity));
                }
                ops.push_str(&stroke_path(&drawing.lines, drawing.width, &object.color));
                ops.push_str("Q\n");
            }
            Kind::Highlight | Kind::Square(_) | Kind::Circle(_) | Kind::Underline | Kind::StrikeOut | Kind::Ink(_) | Kind::Note { .. } | Kind::Link(_) => {
                annotations.push((object.id, annotation(doc, geom, object, opacity(object))?));
            }
        }
    }

    // Invisible OCR text is written in user space, outside the flipped page space.
    let mut top = String::new();
    if let Some(layer) = ocr.filter(|l| !l.words.is_empty()) {
        let base = res.font(doc, Face::Manrope)?.clone();
        let font = res.loaded_font(Face::Manrope)?;
        let chars = layer.words.iter().flat_map(|word| word.text.chars()).filter(|ch| !ch.is_control());
        let (font_id, codes) = fonts::embed_ocr_font(doc, &base, &font, chars)?;
        let mut resource = format!("FudeOCR{}", font_id.0);
        while doc.objects.values().any(|object| resource_key_exists(object, resource.as_bytes(), 0)) { resource.push('X'); }
        push_unique(&mut refs.fonts, resource.clone(), font_id);
        for word in &layer.words {
            let text: String = word.text.chars().filter(|c| !c.is_control()).collect();
            if text.trim().is_empty() || word.w <= 0.0 || word.h <= 0.0 || !word.x.is_finite() || !word.y.is_finite() {
                continue;
            }
            let size = word.h / (font.ascent - font.descent);
            let width: f32 = text.chars().map(|ch| font.glyph(ch).map(|id| font.advance(id)).unwrap_or(1.0) * size).sum();
            let stretch = (word.w / width.max(0.1) * 100.0).clamp(10.0, 500.0);
            let (x, y) = geom.to_pdf_point(word.x, word.y + word.h + font.descent * size);
            let encoded: Vec<u8> = text.chars().flat_map(|ch| codes[&ch].to_be_bytes()).collect();
            top.push_str(&format!("BT 3 Tr /{resource} {} Tf {} Tz 1 0 0 1 {} {} Tm {}Tj ET\n", n(size), n(stretch), n(x), n(y), fonts::hex_string(&encoded)));
        }
    }

    let mut content = Vec::new();
    content.extend_from_slice(LAYER_MARK);
    content.push(b'\n');
    // The text state outlives BT and ET, so the invisible layer is closed off, and the
    // page objects start from the default one whatever the original content left behind.
    if !top.is_empty() {
        content.extend_from_slice(format!("q\n{top}Q\n").as_bytes());
    }
    if !ops.is_empty() {
        content.extend_from_slice(format!("q\n{}0 Tr 100 Tz 0 Tc 0 Tw\n", matrix_command(geom.base_matrix())).as_bytes());
        content.extend_from_slice(ops.as_bytes());
        content.extend_from_slice(b"Q\n");
    }
    Ok((PageWrite { content, annotations }, refs))
}

/// Installs a built page: registers resources and writes its layer, replacing the one
/// this session wrote before. Returns the id of the new layer, if the page has one.
pub fn install(doc: &mut Document, page: ObjectId, write: &PageWrite, refs: &Refs, previous: Option<ObjectId>) -> PdfResult<Option<ObjectId>> {
    install_resources(doc, page, refs)?;
    set_layer_content(doc, page, write.content.clone(), previous)
}

/// Registers the resources a built page refers to.
fn install_resources(doc: &mut Document, page: ObjectId, refs: &Refs) -> PdfResult<()> {
    for (name, id) in &refs.fonts {
        set_resource(doc, page, b"Font", name.as_bytes(), Object::Reference(*id))?;
    }
    for (name, id) in &refs.states {
        set_resource(doc, page, b"ExtGState", name.as_bytes(), Object::Reference(*id))?;
    }
    for (name, id) in &refs.xobjects {
        set_resource(doc, page, b"XObject", name.as_bytes(), Object::Reference(*id))?;
    }
    Ok(())
}

/// Annotation dictionary for markup objects, with an appearance stream where the
/// viewer would otherwise draw its own default.
fn annotation(doc: &mut Document, geom: &PageGeom, object: &Overlay, opacity: f32) -> PdfResult<Dictionary> {
    let bounds = frame_bounds(object);
    let rect = geom.to_pdf_rect(&bounds);
    let mut dict = dictionary! {
        "Type" => "Annot",
        "NM" => format!("fude-{}", object.id),
        "F" => 4,
        "Rect" => Object::Array(rect.iter().map(|v| Object::Real(n(*v) as f64)).collect()),
    };
    let percent = (opacity * 100.0).round() / 100.0;
    if percent < 1.0 {
        dict.set("CA", Object::Real(percent as f64));
    }
    let corners = |u: f32, v: f32| {
        let (x, y) = local_to_page(object, u, v);
        geom.to_pdf_point(x, y)
    };
    match &object.kind {
        Kind::Highlight => {
            dict.set("Subtype", "Highlight");
            dict.set("IC", color_array(&object.color));
            dict.set("QuadPoints", quads(&[corners(0.0, 0.0), corners(object.w, 0.0), corners(0.0, object.h), corners(object.w, object.h)]));
        }
        Kind::Underline | Kind::StrikeOut => {
            let thin = object.h.min(3.0).max(1.0);
            let band = match object.kind {
                Kind::Underline => (object.h - thin, object.h),
                _ => (object.h / 2.0 - thin / 2.0, object.h / 2.0 + thin / 2.0),
            };
            dict.set("Subtype", if matches!(object.kind, Kind::Underline) { "Underline" } else { "StrikeOut" });
            dict.set("C", color_array(&object.color));
            dict.set("QuadPoints", quads(&[corners(0.0, band.0), corners(object.w, band.0), corners(0.0, band.1), corners(object.w, band.1)]));
        }
        Kind::Square(style) | Kind::Circle(style) => {
            let circle = matches!(object.kind, Kind::Circle(_));
            dict.set("Subtype", if circle { "Circle" } else { "Square" });
            let stroke = style.stroke.eq_ignore_ascii_case("none") || style.stroke_width <= 0.0;
            if !style.fill.eq_ignore_ascii_case("none") {
                dict.set("IC", color_array(&style.fill));
            }
            if !stroke {
                dict.set("C", color_array(&style.stroke));
            }
            dict.set("BS", Object::Dictionary(dictionary! { "W" => Object::Real(n(style.stroke_width) as f64), "S" => "S" }));
            let mut body = String::new();
            if circle {
                body.push_str(&ellipse_command(0.0, 0.0, object.w, object.h));
            } else {
                body.push_str(&format!("0 0 {} {} re\n", n(object.w), n(object.h)));
            }
            body.push_str(match (!style.fill.eq_ignore_ascii_case("none"), !stroke) {
                (true, true) => "B*\n",
                (true, false) => "f*\n",
                _ => "S\n",
            });
            let (width, height) = (bounds.w, bounds.h);
            let radians = object.angle.to_radians();
            let (cos, sin) = (radians.cos(), radians.sin());
            let matrix = [cos, sin, -sin, cos, width / 2.0 - (cos * object.w / 2.0 - sin * object.h / 2.0), height / 2.0 - (sin * object.w / 2.0 + cos * object.h / 2.0)];
            let mut content = format!("q {}1 0 0 -1 0 {} cm\n{} w\n", matrix_command(matrix), n(object.h), n(if stroke { style.stroke_width } else { 1.0 }));
            if !style.fill.eq_ignore_ascii_case("none") {
                let [r, g, b] = rgb(&style.fill);
                content.push_str(&format!("{} {} {} rg\n", n(r), n(g), n(b)));
            }
            if !stroke {
                let [r, g, b] = rgb(&style.stroke);
                content.push_str(&format!("{} {} {} RG\n", n(r), n(g), n(b)));
            }
            content.push_str(&body);
            content.push_str("Q\n");
            dict.set("AP", Object::Dictionary(dictionary! { "N" => appearance(doc, content, width, height, rect, geom)? }));
        }
        Kind::Ink(drawing) => {
            dict.set("Subtype", "Ink");
            dict.set("C", color_array(&object.color));
            dict.set("InkList", Object::Array(drawing.lines.iter().filter(|l| l.len() >= 2).map(|line| Object::Array(line.iter().flat_map(|[u, v]| { let (x, y) = corners(*u, *v); [Object::Real(n(x) as f64), Object::Real(n(y) as f64)] }).collect())).collect()));
            dict.set("BS", Object::Dictionary(dictionary! { "W" => Object::Real(n(drawing.width) as f64), "S" => "S" }));
            let mut content = format!("q {}1 0 0 -1 0 {} cm\n", matrix_command(ap_matrix(object, &bounds)), n(object.h));
            content.push_str(&stroke_path(&drawing.lines, drawing.width, &object.color));
            content.push_str("Q\n");
            dict.set("AP", Object::Dictionary(dictionary! { "N" => appearance(doc, content, bounds.w, bounds.h, rect, geom)? }));
        }
        Kind::Note { text } => {
            dict.set("Subtype", "Text");
            dict.set("Contents", crate::utf16_string(text));
            dict.set("Name", "Note");
            dict.set("C", color_array(&object.color));
        }
        Kind::Link(target) => {
            dict.set("Subtype", "Link");
            dict.set("Border", Object::Array(vec![Object::Integer(0), Object::Integer(0), Object::Integer(0)]));
            match (&target.url, target.page) {
                (Some(url), _) => dict.set("A", Object::Dictionary(dictionary! { "S" => "URI", "URI" => Object::String(url.clone().into_bytes(), lopdf::StringFormat::Literal) })),
                (None, Some(_)) => dict.set("FudeDest", target.page.map(|page| Object::Integer(i64::from(page))).unwrap_or(Object::Null)),
                (None, None) => {}
            }
        }
        _ => unreachable!("only annotation kinds reach here"),
    }
    Ok(dict)
}

fn quads(points: &[(f32, f32); 4]) -> Object {
    Object::Array(points.iter().flat_map(|(x, y)| [Object::Real(n(*x) as f64), Object::Real(n(*y) as f64)]).collect())
}

/// Matrix that maps the top-down local frame into the appearance stream, whose box is
/// the axis-aligned bounds of the rotated frame.
fn ap_matrix(object: &Overlay, bounds: &Rect) -> [f32; 6] {
    let radians = object.angle.to_radians();
    let (cos, sin) = (radians.cos(), radians.sin());
    [cos, sin, -sin, cos, bounds.w / 2.0 - (cos * object.w / 2.0 - sin * object.h / 2.0), bounds.h / 2.0 - (sin * object.w / 2.0 + cos * object.h / 2.0)]
}

fn appearance(doc: &mut Document, content: String, width: f32, height: f32, rect: [f32; 4], geom: &PageGeom) -> PdfResult<ObjectId> {
    let unit = geom.unit;
    let scale = |values: [f32; 6]| values.iter().map(|v| Object::Real(n(v * unit) as f64)).collect();
    let matrix = Object::Array(scale([1.0, 0.0, 0.0, 1.0, rect[0], rect[1]]));
    let bbox = Object::Array(vec![Object::Real(0.0), Object::Real(0.0), Object::Real(n(width * unit) as f64), Object::Real(n(height * unit) as f64)]);
    let mut stream = Stream::new(
        dictionary! {
            "Type" => "XObject",
            "Subtype" => "Form",
            "BBox" => bbox,
            "Matrix" => matrix,
            "Resources" => Object::Dictionary(Dictionary::new()),
        },
        format!("q {} 0 0 {} 0 0 cm\n{}Q\n", n(unit), n(unit), content).into_bytes(),
    );
    stream.compress()?;
    Ok(doc.add_object(Object::Stream(stream)))
}

/// Model id stored in `/NM` of an annotation written by Fude PDF.
pub(crate) fn fude_id(doc: &Document, annot: ObjectId) -> Option<u32> {
    let dict = doc.get_dictionary(annot).ok()?;
    let bytes = match dict.get(b"NM").ok()? {
        Object::Name(name) => name.clone(),
        Object::String(text, _) => text.clone(),
        _ => return None,
    };
    std::str::from_utf8(&bytes).ok()?.strip_prefix("fude-")?.parse().ok()
}

/// Places the annotations of a built page: existing ones are updated in place, stale
/// ones (and their popups) are removed, new ones are appended to `/Annots`.
pub fn sync_annotations(doc: &mut Document, page: ObjectId, annotations: &[(u32, Dictionary)]) -> PdfResult<()> {
    let mut existing: Vec<(ObjectId, u32)> = Vec::new();
    for annot in page_annotation_ids(doc, page) {
        if let Some(id) = fude_id(doc, annot) {
            existing.push((annot, id));
        }
    }
    let wanted: BTreeSet<u32> = annotations.iter().map(|(id, _)| *id).collect();
    let mut stale: Vec<ObjectId> = existing.iter().filter(|(_, id)| !wanted.contains(id)).map(|(annot, _)| *annot).collect();
    for annot in stale.clone() {
        if let Ok(popup) = doc.get_dictionary(annot).and_then(|d| d.get(b"Popup")).and_then(Object::as_reference) {
            stale.push(popup);
        }
    }
    if !stale.is_empty() {
        for annot in &stale {
            doc.objects.remove(annot);
        }
        annots_array_mut(doc, page)?.retain(|item| item.as_reference().ok().is_none_or(|id| !stale.contains(&id)));
    }
    let current: BTreeMap<u32, ObjectId> = existing.into_iter().filter(|(_, id)| wanted.contains(id)).map(|(annot, id)| (id, annot)).collect();
    let mut added = Vec::new();
    for (id, dict) in annotations {
        match current.get(id) {
            Some(annot) => {
                let mut merged = dict.clone();
                // Replies, popups and review data stay with the annotation; the text of a
                // note comes from the model.
                let is_note = merged.get(b"Subtype").and_then(Object::as_name).is_ok_and(|s| s == b"Text");
                for key in [b"Popup".as_slice(), b"P", b"T", b"M", b"Subj", b"IRT", b"RT", b"OC", b"CreationDate", b"ModDate"] {
                    if let Ok(value) = doc.get_dictionary(*annot).and_then(|d| d.get(key).cloned()) {
                        merged.set(key.to_vec(), value);
                    }
                }
                if !is_note {
                    for key in [b"Contents".as_slice(), b"RC"] {
                        if let Ok(value) = doc.get_dictionary(*annot).and_then(|d| d.get(key).cloned()) {
                            merged.set(key.to_vec(), value);
                        }
                    }
                }
                doc.objects.insert(*annot, Object::Dictionary(merged));
            }
            None => added.push(Object::Reference(doc.add_object(Object::Dictionary(dict.clone())))),
        }
    }
    if !added.is_empty() {
        annots_array_mut(doc, page)?.extend(added);
    }
    Ok(())
}

/// Writes annotations as permanent page content (a separate stream after the layer).
pub fn flatten(doc: &mut Document, res: &mut Resources, page: ObjectId, geom: &PageGeom, objects: &[Overlay]) -> PdfResult<()> {
    let (write, refs) = build(doc, res, geom, objects, None, &[], true)?;
    if refs.fonts.is_empty() && refs.states.is_empty() && refs.xobjects.is_empty() && write.content.len() <= LAYER_MARK.len() + 1 {
        return Ok(());
    }
    install_resources(doc, page, &refs)?;
    let mut stream = Stream::new(dictionary! {}, write.content);
    stream.compress()?;
    let id = doc.add_object(Object::Stream(stream));
    let mut ids: Vec<ObjectId> = Vec::new();
    match doc.get_dictionary(page)?.get(b"Contents") {
        Ok(Object::Reference(existing)) => ids.push(*existing),
        Ok(Object::Array(items)) => ids.extend(items.iter().filter_map(|i| i.as_reference().ok())),
        _ => {}
    }
    ids.push(id);
    doc.get_dictionary_mut(page)?.set("Contents", Object::Array(ids.into_iter().map(Object::Reference).collect()));
    Ok(())
}

pub fn page_annotation_ids(doc: &Document, page: ObjectId) -> Vec<ObjectId> {
    crate::session::page_annotation_ids(doc, page)
}

#[cfg(test)]
mod tests {
    use super::*;
    use fude_core::{Font, PageInfo};

    fn geom() -> PageGeom {
        PageGeom { media: [0.0, 0.0, 595.0, 842.0], crop: [0.0, 0.0, 595.0, 842.0], unit: 1.0, rotation: 0 }
    }

    fn text_object(text: &str) -> Overlay {
        Overlay { id: 1, kind: Kind::Text(TextStyle { text: text.into(), font: Font::Manrope, size: 14.0, ..Default::default() }), x: 100.0, y: 200.0, w: 300.0, h: 20.0, color: "#142947".into(), opacity: 100, angle: 0.0, label: None }
    }

    #[test]
    fn alpha_preserves_intermediate_percentages() {
        let mut doc = Document::with_version("1.7");
        let mut res = Resources::default();
        for percent in [0, 1, 25, 80, 100] {
            let id = res.opacity(&mut doc, percent);
            for name in [b"ca", b"CA"] {
                let value = doc.get_dictionary(id).unwrap().get(name).unwrap().as_float().unwrap();
                assert!((value as f64 - f64::from(percent) / 100.0).abs() < 0.00001);
            }
        }
    }

    #[test]
    fn text_layer_uses_the_crop_box_origin() {
        let mut doc = Document::with_version("1.5");
        let mut res = Resources::default();
        let page_geom = PageGeom { media: [0.0, 0.0, 605.0, 862.0], crop: [10.0, 20.0, 605.0, 862.0], unit: 1.0, rotation: 0 };
        let (write, _) = build(&mut doc, &mut res, &page_geom, &[text_object("Привет")], None, &[], false).unwrap();
        let content = String::from_utf8(write.content).unwrap();
        assert!(content.starts_with("% Fude PDF layer"));
        assert!(content.contains("1 0 0 -1 10 862 cm"), "{content}");
        assert!(content.contains("/FudeManropeRegular 14 Tf"));
        assert!(content.contains("Tj"));
        assert!(write.annotations.is_empty());
    }

    #[test]
    fn ink_bounds_pad_the_strokes() {
        let bounds = ink_bounds(&[vec![[10.0, 20.0], [50.0, 70.0]]], 3.0);
        assert_eq!(bounds, Rect { x: 4.0, y: 14.0, w: 52.0, h: 62.0 });
    }

    #[test]
    fn annotations_get_names_and_apis() {
        let mut doc = Document::with_version("1.5");
        let mut res = Resources::default();
        let mut highlight = text_object("");
        highlight.kind = Kind::Highlight;
        highlight.w = 120.0;
        highlight.h = 16.0;
        let square = Overlay { kind: Kind::Square(fude_core::ShapeStyle { fill: "none".into(), stroke: "#ff0000".into(), stroke_width: 2.0 }), ..text_object("") };
        let note = Overlay { kind: Kind::Note { text: "Проверить".into() }, ..text_object("") };
        let (write, _) = build(&mut doc, &mut res, &geom(), &[highlight, square, note], None, &[], false).unwrap();
        assert_eq!(write.annotations.len(), 3);
        assert_eq!(write.annotations[0].1.get(b"NM").unwrap().as_name().unwrap(), b"fude-1");
        assert_eq!(write.annotations[0].1.get(b"Subtype").unwrap().as_name().unwrap(), b"Highlight");
        assert!(write.annotations[1].1.has(b"AP"));
        assert!(write.annotations[2].1.get(b"Contents").is_ok());
    }

    #[test]
    fn frame_bounds_grow_with_rotation() {
        let mut object = text_object("");
        object.angle = 90.0;
        let bounds = frame_bounds(&object);
        assert!((bounds.w - 20.0).abs() < 0.01 && (bounds.h - 300.0).abs() < 0.01, "{bounds:?}");
        let _ = PageInfo { id: 1, width: 1.0, height: 1.0, rotation: 0 };
    }

    #[test]
    fn installing_registers_fonts_and_layer() {
        let mut doc = Document::with_version("1.5");
        let pages_id = doc.add_object(Object::Dictionary(dictionary! { "Type" => "Pages" }));
        let page = doc.add_object(Object::Dictionary(dictionary! { "Type" => "Page", "Parent" => pages_id }));
        let catalog = doc.add_object(Object::Dictionary(dictionary! { "Type" => "Catalog", "Pages" => pages_id }));
        let page_geom = geom();
        let mut res = Resources::default();
        let (write, refs) = build(&mut doc, &mut res, &page_geom, &[text_object("Тест")], None, &[], false).unwrap();
        install(&mut doc, page, &write, &refs, None).unwrap();
        let dict = doc.get_dictionary(page).unwrap();
        let contents = dict.get(b"Contents").unwrap().clone();
        let ids = match contents {
            Object::Array(items) => items,
            single => vec![single],
        };
        assert_eq!(ids.len(), 1);
        assert!(doc.get_dictionary(page).unwrap().has(b"Resources"));
        let _ = catalog;
    }
}
