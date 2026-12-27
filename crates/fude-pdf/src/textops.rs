//! Content stream interpreter: glyph positions, colours and the edits a redaction or a
//! text replacement needs. Text extraction here is independent of the viewer, so what
//! is removed can be checked against what the file still contains.
use std::collections::BTreeMap;

use fude_core::Rect;

use lopdf::content::{Content, Operation};
use lopdf::{Dictionary, Document, Object, ObjectId};

use crate::geom::PageGeom;
use crate::{n, number, PdfError, PdfResult};

const MAX_DEPTH: usize = 24;
const MAX_OPS: usize = 4_000_000;

/// One character as drawn on the page, in page space.
#[derive(Clone, Debug, PartialEq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Glyph {
    pub ch: char,
    pub x: f32,
    pub right: f32,
    pub top: f32,
    /// Page-space y of the baseline.
    pub bottom: f32,
    pub size: f32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fill: Option<[f32; 3]>,
    /// Drawn with render mode 3 (invisible OCR layer or hidden text).
    pub hidden: bool,
    pub bold: bool,
    pub italic: bool,
    pub font: String,
}

impl Glyph {
    /// The line box of the glyph: from the ascent line to an estimated descent.
    pub fn rect(&self) -> Rect {
        Rect { x: self.x, y: self.top, w: (self.right - self.x).max(0.0), h: (self.bottom - self.top + self.size * 0.22).max(0.0) }
    }
}

/// Decisions the caller makes while the interpreter walks a page.
pub trait Sink {
    /// Whether to keep a glyph.
    fn glyph(&mut self, glyph: &Glyph) -> bool {
        let _ = glyph;
        true
    }
    /// Whether to keep a painted path whose bounds in page space are `bounds`.
    fn path(&mut self, bounds: Rect) -> bool {
        let _ = bounds;
        true
    }
    /// Whether to keep an image (XObject or inline) placed in `bounds`; `keep` may
    /// return `ImageDecision::Blank` to blank the covered part instead.
    fn image(&mut self, bounds: Rect, xobject: Option<ObjectId>) -> ImageDecision {
        let _ = (bounds, xobject);
        ImageDecision::Keep
    }
    /// Called for every image drawn directly by the page (not inside a form), before
    /// `image`. `occurrence` counts the draws of `xobject` on the page from zero.
    /// Returning a resource name makes the page draw that XObject instead.
    fn replace(&mut self, bounds: Rect, xobject: ObjectId, occurrence: u32) -> Option<Vec<u8>> {
        let _ = (bounds, xobject, occurrence);
        None
    }
}

/// The object id behind a value of `pack_id`.
/// The object id behind a value of `pack_id`.
pub fn unpack_id(packed: u64) -> ObjectId {
    ((packed >> 16) as u32, (packed & 0xffff) as u16)
}

/// Object number and generation of an image XObject packed into one integer.
pub fn pack_id(id: ObjectId) -> u64 {
    (u64::from(id.0) << 16) | u64::from(id.1)
}

/// One image drawn directly by a page, in page units.
#[derive(Clone, Debug, PartialEq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlacedImage {
    pub xobject: u64,
    pub occurrence: u32,
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

#[derive(Default)]
struct Listing {
    images: Vec<PlacedImage>,
}

impl Sink for Listing {
    fn replace(&mut self, bounds: Rect, xobject: ObjectId, occurrence: u32) -> Option<Vec<u8>> {
        self.images.push(PlacedImage { xobject: pack_id(xobject), occurrence, x: bounds.x, y: bounds.y, w: bounds.w, h: bounds.h });
        None
    }
}

/// Images the page draws itself, in drawing order. Images inside form XObjects and
/// inline images are not listed: they cannot be replaced one by one.
pub fn placed_images(doc: &Document, page: ObjectId, geom: &PageGeom) -> PdfResult<Vec<PlacedImage>> {
    let mut interpreter = Interpreter::new(doc, geom);
    let mut sink = Listing::default();
    interpreter.walk(page, &mut sink)?;
    Ok(sink.images)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImageDecision {
    Keep,
    Remove,
    /// Rewrite the image with the covered pixels blanked out.
    Blank,
}

/// A sink that records every glyph and keeps everything.
#[derive(Default)]
pub struct Recording {
    pub glyphs: Vec<Glyph>,
}

impl Sink for Recording {
    fn glyph(&mut self, glyph: &Glyph) -> bool {
        self.glyphs.push(glyph.clone());
        true
    }
}

/// A content stream to replace after walking the page.
#[derive(Clone, Debug)]
pub struct StreamEdit {
    pub stream: ObjectId,
    pub operations: Vec<Operation>,
}

/// Result of walking a page with a sink.
pub struct Walk {
    /// New operations of every visited stream, keyed by stream.
    pub edits: Vec<StreamEdit>,
    /// Streams whose operations changed.
    pub changed: Vec<ObjectId>,
    /// Images the sink decided to blank: `(xobject, matrix that places its unit square in user space)`.
    pub blanks: Vec<(ObjectId, [f32; 6])>,
    /// Form XObjects entered from the page: `(form, owning form or None for the page, resource name)`.
    pub aliases: Vec<(ObjectId, Option<ObjectId>, Vec<u8>)>,
    /// Images or inline images that intersect a removed region but could not be rewritten.
    pub blocked: usize,
}

#[derive(Clone)]
struct GState {
    ctm: [f32; 6],
    fill: Option<[f32; 3]>,
}

#[derive(Clone, Default)]
struct TextState {
    font: Option<ObjectId>,
    size: f32,
    char_spacing: f32,
    word_spacing: f32,
    scale: f32,
    leading: f32,
    rise: f32,
    render: i64,
}

struct FontCtx<'a> {
    encoding: lopdf::Encoding<'a>,
    code_len: usize,
    widths: Widths,
    ascent: f32,
    descent: f32,
    name: String,
    bold: bool,
    italic: bool,
}

enum Widths {
    Simple { first: i64, widths: Vec<f32>, default: f32 },
    Cid { default: f32, ranges: Vec<(u32, u32, f32)> },
}

impl Widths {
    fn of(&self, code: u32) -> f32 {
        match self {
            Widths::Simple { first, widths, default } => widths.get((code as i64 - first).max(0) as usize).copied().unwrap_or(*default),
            Widths::Cid { default, ranges } => ranges.iter().find(|(lo, hi, _)| *lo <= code && code <= *hi).map(|(_, _, w)| *w).unwrap_or(*default),
        }
    }
}

fn mul(m: [f32; 6], n: [f32; 6]) -> [f32; 6] {
    [m[0] * n[0] + m[1] * n[2], m[0] * n[1] + m[1] * n[3], m[2] * n[0] + m[3] * n[2], m[2] * n[1] + m[3] * n[3], m[4] * n[0] + m[5] * n[2] + n[4], m[4] * n[1] + m[5] * n[3] + n[5]]
}

pub fn apply(m: [f32; 6], x: f32, y: f32) -> (f32, f32) {
    (m[0] * x + m[2] * y + m[4], m[1] * x + m[3] * y + m[5])
}

/// `[a b c d e f]` given as six operands of `cm` or `Tm`.
fn matrix6(operands: &[Object]) -> Option<[f32; 6]> {
    if operands.len() < 6 {
        return None;
    }
    let mut values = [1.0f32, 0.0, 0.0, 1.0, 0.0, 0.0];
    for (slot, item) in values.iter_mut().zip(operands.iter()) {
        *slot = number(item)?;
    }
    Some(values)
}

#[allow(dead_code)]
fn inverse(m: [f32; 6]) -> Option<[f32; 6]> {
    let det = m[0] * m[3] - m[1] * m[2];
    if det.abs() < 1e-9 {
        return None;
    }
    Some([m[3] / det, -m[1] / det, -m[2] / det, m[0] / det, (m[2] * m[5] - m[3] * m[4]) / det, (m[1] * m[4] - m[0] * m[5]) / det])
}

fn matrix(object: Option<&Object>) -> Option<[f32; 6]> {
    let items = object?.as_array().ok()?;
    if items.len() < 6 {
        return None;
    }
    let mut values = [1.0f32, 0.0, 0.0, 1.0, 0.0, 0.0];
    for (slot, item) in values.iter_mut().zip(items.iter()) {
        *slot = number(item)?;
    }
    Some(values)
}

/// A named entry of a resource category (`Font`, `XObject`, …); the category itself may
/// be an indirect object.
fn resource<'a>(doc: &'a Document, resources: &'a Dictionary, category: &[u8], name: &[u8]) -> Option<&'a Object> {
    let mut table = resources.get(category).ok()?;
    for _ in 0..8 {
        match table {
            Object::Reference(id) => table = doc.get_object(*id).ok()?,
            _ => break,
        }
    }
    table.as_dict().ok()?.get(name).ok()
}

fn deref<'a>(doc: &'a Document, object: &'a Object) -> Option<&'a Dictionary> {
    match object {
        Object::Dictionary(dict) => Some(dict),
        Object::Reference(id) => doc.get_dictionary(*id).ok(),
        _ => None,
    }
}

/// Names the fonts whose data is not embedded in the file.
pub fn unembedded_fonts(doc: &Document, page: ObjectId) -> Vec<String> {
    let mut names = Vec::new();
    let mut seen = Vec::new();
    visit_font_resources(doc, page, &mut names, &mut seen, 0);
    names.sort();
    names.dedup();
    names
}

fn visit_font_resources(doc: &Document, owner: ObjectId, names: &mut Vec<String>, seen: &mut Vec<ObjectId>, depth: usize) {
    if depth > MAX_DEPTH || seen.contains(&owner) {
        return;
    }
    seen.push(owner);
    let Some(resources) = crate::geom::resources_dict(doc, owner) else { return };
    if let Some(fonts) = resources.get(b"Font").ok().and_then(|o| deref(doc, o)) {
        for value in fonts.iter().map(|(_, value)| value) {
            let Some(id) = value.as_reference().ok() else { continue };
            let Some(font) = deref(doc, value) else { continue };
            let name = font.get(b"BaseFont").and_then(Object::as_name).map(|n| String::from_utf8_lossy(n).into_owned()).unwrap_or_default();
            let embedded = font.get(b"FontDescriptor").ok().and_then(|o| deref(doc, o)).is_some_and(|d| [b"FontFile".as_slice(), b"FontFile2", b"FontFile3"].iter().any(|k| d.has(*k)))
                || font.get(b"DescendantFonts").and_then(Object::as_array).is_ok_and(|kids| kids.iter().filter_map(|k| k.as_reference().ok()).any(|kid| doc.get_dictionary(kid).is_ok_and(|cid| cid.get(b"FontDescriptor").ok().and_then(|o| deref(doc, o)).is_some_and(|d| d.has(b"FontFile2") || d.has(b"FontFile3")))));
            let standard = matches!(name.trim_start_matches('+'), "Helvetica" | "Helvetica-Bold" | "Helvetica-Oblique" | "Helvetica-BoldOblique" | "Times-Roman" | "Times-Bold" | "Times-Italic" | "Times-BoldItalic" | "Courier" | "Courier-Bold" | "Courier-Oblique" | "Courier-BoldOblique" | "Symbol" | "ZapfDingbats");
            if !embedded && !standard && !name.is_empty() {
                names.push(name);
            }
            let _ = id;
        }
    }
    if let Some(forms) = resources.get(b"XObject").ok().and_then(|o| deref(doc, o)) {
        for value in forms.iter().map(|(_, value)| value) {
            if let (Ok(id), Some(form)) = (value.as_reference(), deref(doc, value)) {
                if form.get(b"Subtype").and_then(Object::as_name).is_ok_and(|s| s == b"Form") {
                    visit_font_resources(doc, id, names, seen, depth + 1);
                }
            }
        }
    }
}

pub struct Interpreter<'a> {
    doc: &'a Document,
    geom: &'a PageGeom,
    fonts: BTreeMap<ObjectId, FontCtx<'a>>,
    gs_stack: Vec<GState>,
    gs: GState,
    text: TextState,
    tm: [f32; 6],
    tlm: [f32; 6],
    edits: Vec<StreamEdit>,
    changed: Vec<ObjectId>,
    aliases: Vec<(ObjectId, Option<ObjectId>, Vec<u8>)>,
    blanks: Vec<(ObjectId, [f32; 6])>,
    blocked: usize,
    op_count: usize,
    image_counts: BTreeMap<ObjectId, u32>,
}

impl<'a> Interpreter<'a> {
    pub fn new(doc: &'a Document, geom: &'a PageGeom) -> Self {
        Interpreter {
            doc,
            geom,
            fonts: BTreeMap::new(),
            gs_stack: Vec::new(),
            gs: GState { ctm: [1.0, 0.0, 0.0, 1.0, 0.0, 0.0], fill: Some([0.0, 0.0, 0.0]) },
            text: TextState { size: 0.0, scale: 100.0, ..Default::default() },
            tm: [1.0, 0.0, 0.0, 1.0, 0.0, 0.0],
            tlm: [1.0, 0.0, 0.0, 1.0, 0.0, 0.0],
            edits: Vec::new(),
            changed: Vec::new(),
            aliases: Vec::new(),
            blanks: Vec::new(),
            blocked: 0,
            op_count: 0,
            image_counts: BTreeMap::new(),
        }
    }

    fn font(&mut self, id: ObjectId) -> Option<&FontCtx<'a>> {
        if self.fonts.contains_key(&id) {
            return self.fonts.get(&id);
        }
        let dict = self.doc.get_dictionary(id).ok()?;
        let subtype = dict.get(b"Subtype").and_then(Object::as_name).unwrap_or(b"");
        let code_len = if subtype == b"Type0" { 2 } else { 1 };
        let encoding = dict.get_font_encoding(self.doc).ok()?;
        let widths = self.widths(dict, code_len)?;
        let descriptor = dict.get(b"FontDescriptor").ok().and_then(|o| deref(self.doc, o));
        let ascent = descriptor.and_then(|d| d.get(b"Ascent").ok()).and_then(number).map(|v| v / 1000.0).unwrap_or(0.9);
        let descent = descriptor.and_then(|d| d.get(b"Descent").ok()).and_then(number).map(|v| v / 1000.0).unwrap_or(-0.25);
        let name = dict.get(b"BaseFont").and_then(Object::as_name).map(|n| String::from_utf8_lossy(n).into_owned()).unwrap_or_default();
        let ctx = FontCtx { encoding, code_len, widths, ascent, descent, name: name.clone(), bold: name.contains("Bold"), italic: name.contains("Italic") || name.contains("Oblique") };
        self.fonts.insert(id, ctx);
        self.fonts.get(&id)
    }

    fn widths(&self, dict: &Dictionary, code_len: usize) -> Option<Widths> {
        if code_len == 2 {
            let descendant = dict.get(b"DescendantFonts").and_then(Object::as_array).ok()?.first()?.as_reference().ok()?;
            let reference = Object::Reference(descendant);
            let cid = deref(self.doc, &reference)?;
            let default = cid.get(b"DW").ok().and_then(number).unwrap_or(500.0);
            let mut ranges = Vec::new();
            if let Ok(items) = cid.get(b"W").and_then(Object::as_array) {
                let mut index = 0;
                while index < items.len() {
                    match (items.get(index).and_then(|o| o.as_i64().ok()), items.get(index + 1)) {
                        (Some(single), Some(next)) if next.as_array().is_ok() => {
                            if let Some(width) = next.as_array().ok().and_then(|w| w.first()).and_then(number) {
                                ranges.push((single as u32, single as u32, width));
                            }
                            index += 2;
                        }
                        (Some(lo), Some(next)) if next.as_i64().is_ok() => {
                            let hi = next.as_i64().unwrap_or(lo) as u32;
                            if let Some(width) = items.get(index + 2).and_then(number) {
                                ranges.push((lo as u32, hi, width));
                            }
                            index += 3;
                        }
                        _ => index += 1,
                    }
                }
            }
            return Some(Widths::Cid { default, ranges });
        }
        let first = dict.get(b"FirstChar").ok().and_then(|o| o.as_i64().ok()).unwrap_or(0);
        let widths: Vec<f32> = dict.get(b"Widths").and_then(Object::as_array).map(|items| items.iter().map(|i| number(i).unwrap_or(0.0)).collect()).unwrap_or_default();
        if widths.is_empty() {
            // Without `/Widths` only the standard 14 fonts have known metrics.
            let name = dict.get(b"BaseFont").and_then(Object::as_name).map(|n| String::from_utf8_lossy(n).into_owned()).unwrap_or_default();
            if let Some(table) = crate::metrics::standard_widths(&name) {
                return Some(Widths::Simple { first: i64::from(crate::metrics::FIRST_CODE), widths: table.iter().map(|w| f32::from(*w)).collect(), default: 0.0 });
            }
        }
        let default = dict.get(b"FontDescriptor").ok().and_then(|o| deref(self.doc, o)).and_then(|d| d.get(b"MissingWidth").ok()).and_then(number).unwrap_or(if widths.is_empty() { 500.0 } else { 0.0 });
        Some(Widths::Simple { first, widths, default })
    }

    fn page_rect(&self, points: &[(f32, f32)]) -> Rect {
        let mut left = f32::INFINITY;
        let mut top = f32::INFINITY;
        let mut right = f32::NEG_INFINITY;
        let mut bottom = f32::NEG_INFINITY;
        for (x, y) in points {
            let (px, py) = self.geom.to_page_point(*x, *y);
            left = left.min(px);
            top = top.min(py);
            right = right.max(px);
            bottom = bottom.max(py);
        }
        Rect { x: left, y: top, w: right - left, h: bottom - top }
    }

    /// Walks the page content; returns the streams to replace when the sink dropped anything.
    pub fn walk<S: Sink>(&mut self, page: ObjectId, sink: &mut S) -> PdfResult<Walk> {
        let streams = content_streams(self.doc, page)?;
        let inherited = crate::geom::resources_dict(self.doc, page).cloned().unwrap_or_default();
        let mut changed = Vec::new();
        for stream in streams {
            let Ok(Object::Stream(object)) = self.doc.get_object(stream) else { continue };
            let content = object.decompressed_content().map_err(lopdf::Error::from)?;
            let ops = Content::decode(&content)?;
            let mut kept = Vec::with_capacity(ops.operations.len());
            if self.run(&ops.operations, &inherited, sink, &mut kept, 0, None)? {
                changed.push(stream);
            }
            self.edits.push(StreamEdit { stream, operations: kept });
        }
        Ok(Walk { edits: std::mem::take(&mut self.edits), changed: changed.into_iter().chain(std::mem::take(&mut self.changed)).collect(), aliases: std::mem::take(&mut self.aliases), blanks: std::mem::take(&mut self.blanks), blocked: self.blocked })
    }

    /// Interprets `ops`, appending the kept operations to `out`. Returns whether anything was dropped.
    #[allow(clippy::too_many_arguments)]
    fn run<S: Sink>(&mut self, ops: &[Operation], resources: &Dictionary, sink: &mut S, out: &mut Vec<Operation>, depth: usize, owner: Option<ObjectId>) -> PdfResult<bool> {
        let mut changed = false;
        let mut index = 0;
        let mut path_start = 0usize;
        let mut path_points: Vec<(f32, f32)> = Vec::new();
        let mut path_has_ops = false;
        let saved_gs = self.gs.clone();
        let saved_text = self.text.clone();
        while index < ops.len() {
            self.op_count += 1;
            if self.op_count > MAX_OPS || depth > MAX_DEPTH {
                return Err(PdfError::new("tooLarge", "Содержимое страницы слишком сложное для обработки"));
            }
            let op = &ops[index];
            let name = op.operator.as_str();
            let operands = &op.operands;
            index += 1;
            match name {
                "q" => {
                    self.gs_stack.push(self.gs.clone());
                    out.push(op.clone());
                }
                "Q" => {
                    if let Some(state) = self.gs_stack.pop() {
                        self.gs = state;
                    }
                    out.push(op.clone());
                }
                "cm" => {
                    if let Some(m) = matrix6(operands) {
                        self.gs.ctm = mul(m, self.gs.ctm);
                    }
                    out.push(op.clone());
                }
                "rg" | "g" | "k" | "sc" | "scn" | "cs" => {
                    if name == "rg" || name == "g" || name == "k" {
                        self.gs.fill = self.fill_color(name, operands);
                    }
                    out.push(op.clone());
                }
                "BT" => {
                    self.tm = [1.0, 0.0, 0.0, 1.0, 0.0, 0.0];
                    self.tlm = self.tm;
                    out.push(op.clone());
                }
                "ET" => out.push(op.clone()),
                "Tf" => {
                    let named = operands.first().and_then(|o| o.as_name().ok()).and_then(|name| resource(self.doc, resources, b"Font", name)).and_then(|o| o.as_reference().ok());
                    if let (Some(font), Some(size)) = (named, operands.get(1).and_then(number)) {
                        self.text.font = font.into();
                        self.text.size = size;
                    }
                    out.push(op.clone());
                }
                "Tc" | "Tw" | "Tz" | "TL" | "Ts" | "Tr" => {
                    let value = operands.first().and_then(number).unwrap_or(0.0);
                    match name {
                        "Tc" => self.text.char_spacing = value,
                        "Tw" => self.text.word_spacing = value,
                        "Tz" => self.text.scale = value,
                        "TL" => self.text.leading = value,
                        "Ts" => self.text.rise = value,
                        _ => self.text.render = value as i64,
                    }
                    out.push(op.clone());
                }
                "Td" | "TD" => {
                    let tx = operands.first().and_then(number).unwrap_or(0.0);
                    let ty = operands.get(1).and_then(number).unwrap_or(0.0);
                    if name == "TD" {
                        self.text.leading = -ty;
                    }
                    self.tlm = mul([1.0, 0.0, 0.0, 1.0, tx, ty], self.tlm);
                    self.tm = self.tlm;
                    out.push(op.clone());
                }
                "Tm" => {
                    if let Some(m) = matrix6(operands) {
                        self.tm = m;
                        self.tlm = m;
                    }
                    out.push(op.clone());
                }
                "T*" => {
                    self.tlm = mul([1.0, 0.0, 0.0, 1.0, 0.0, -self.text.leading], self.tlm);
                    self.tm = self.tlm;
                    out.push(op.clone());
                }
                "Tj" | "'" | "\"" | "TJ" => {
                    // The quote operators start a new line and, for `"`, set spacing first.
                    if name == "\"" {
                        self.text.word_spacing = operands.first().and_then(number).unwrap_or(0.0);
                        self.text.char_spacing = operands.get(1).and_then(number).unwrap_or(0.0);
                    }
                    if name == "'" || name == "\"" {
                        self.tlm = mul([1.0, 0.0, 0.0, 1.0, 0.0, -self.text.leading], self.tlm);
                        self.tm = self.tlm;
                    }
                    let elements: Vec<Object> = match name {
                        "Tj" | "'" => operands.iter().take(1).cloned().collect(),
                        "\"" => operands.get(2).cloned().into_iter().collect(),
                        _ => operands.first().and_then(|o| o.as_array().ok()).cloned().unwrap_or_default(),
                    };
                    match self.filter_elements(&elements, sink) {
                        None => out.push(op.clone()),
                        Some(pieces) => {
                            changed = true;
                            if name == "\"" {
                                out.push(Operation::new("Tw", vec![Object::Real(self.text.word_spacing as f64)]));
                                out.push(Operation::new("Tc", vec![Object::Real(self.text.char_spacing as f64)]));
                                out.push(Operation::new("T*", vec![]));
                            } else if name == "\'" {
                                out.push(Operation::new("T*", vec![]));
                            }
                            // Kept strings with `TJ` adjustments standing in for the removed glyphs.
                            let mut array = Vec::new();
                            for piece in pieces {
                                match piece {
                                    Piece::Text(bytes) => array.push(Object::String(bytes, lopdf::StringFormat::Literal)),
                                    Piece::Adjust(value) if value.abs() >= 0.01 => array.push(Object::Real(n(value) as f64)),
                                    Piece::Adjust(_) => {}
                                }
                            }
                            if array.len() == 1 && matches!(array[0], Object::String(_, _)) {
                                out.push(Operation::new("Tj", array));
                            } else if !array.is_empty() {
                                out.push(Operation::new("TJ", vec![Object::Array(array)]));
                            }
                        }
                    }
                }
                "Do" => {
                    let name_bytes = operands.first().and_then(|o| o.as_name().ok()).map(|n| n.to_vec());
                    let target = name_bytes.as_deref().and_then(|key| resource(self.doc, resources, b"XObject", key)).and_then(|o| o.as_reference().ok());
                    match target {
                        Some(id) => {
                            let subtype = self.doc.get_object(id).ok().and_then(|o| o.as_stream().ok()).map(|s| s.dict.get(b"Subtype").and_then(Object::as_name).unwrap_or(b"").to_vec()).unwrap_or_default();
                            if subtype == b"Form" {
                                let matrix_data = self.doc.get_object(id).ok().and_then(|o| o.as_stream().ok()).and_then(|s| s.dict.get(b"Matrix").ok().cloned());
                                let form_resources = self.doc.get_object(id).ok().and_then(|o| o.as_stream().ok()).and_then(|s| s.dict.get(b"Resources").ok().cloned());
                                let bbox = self.doc.get_object(id).ok().and_then(|o| o.as_stream().ok()).and_then(|s| s.dict.get(b"BBox").ok().cloned());
                                let saved = (self.gs.clone(), self.text.clone(), self.tm, self.tlm);
                                if let Some(m) = matrix(matrix_data.as_ref()) {
                                    self.gs.ctm = mul(m, self.gs.ctm);
                                }
                                let Ok(Object::Stream(form)) = self.doc.get_object(id) else {
                                    out.push(op.clone());
                                    continue;
                                };
                                let content = form.decompressed_content().map_err(lopdf::Error::from)?;
                                let form_ops = Content::decode(&content)?;
                                let form_resources_dict: Dictionary = match form_resources.as_ref().and_then(|o| deref(self.doc, o)) {
                                    Some(dict) => dict.clone(),
                                    None => resources.clone(),
                                };
                                let mut form_out = Vec::new();
                                self.aliases.push((id, owner, name_bytes.clone().unwrap_or_default()));
                                let form_changed = self.run(&form_ops.operations, &form_resources_dict, sink, &mut form_out, depth + 1, Some(id))?;
                                let bbox_rect = bbox.as_ref().and_then(|b| crate::pdf_rect(b)).map(|r| self.page_rect(&[(r[0], r[1]), (r[2], r[1]), (r[0], r[3]), (r[2], r[3])])).unwrap_or(Rect { x: 0.0, y: 0.0, w: 0.0, h: 0.0 });
                                let keep = sink.path(bbox_rect);
                                if form_changed {
                                    changed = true;
                                    self.changed.push(id);
                                }
                                self.edits.retain(|e| e.stream != id);
                                self.edits.push(StreamEdit { stream: id, operations: form_out });
                                (self.gs, self.text, self.tm, self.tlm) = saved;
                                if keep {
                                    out.push(op.clone());
                                } else {
                                    changed = true;
                                }
                            } else if subtype == b"Image" {
                                let bounds = self.page_rect(&[apply(self.gs.ctm, 0.0, 0.0), apply(self.gs.ctm, 1.0, 0.0), apply(self.gs.ctm, 0.0, 1.0), apply(self.gs.ctm, 1.0, 1.0)]);
                                let count = self.image_counts.entry(id).or_insert(0);
                                let occurrence = *count;
                                *count += 1;
                                if let Some(name) = sink.replace(bounds, id, occurrence) {
                                    out.push(Operation::new("Do", vec![Object::Name(name)]));
                                    changed = true;
                                    continue;
                                }
                                match sink.image(bounds, Some(id)) {
                                    ImageDecision::Keep => out.push(op.clone()),
                                    ImageDecision::Remove => changed = true,
                                    ImageDecision::Blank => {
                                        self.blanks.push((id, self.gs.ctm));
                                        out.push(op.clone());
                                    }
                                }
                            } else {
                                out.push(op.clone());
                            }
                        }
                        None => out.push(op.clone()),
                    }
                }
                "BI" => {
                    if let Some(Object::Stream(image)) = operands.first() {
                        let (w, h) = (image.dict.get(b"Width").ok().and_then(|o| o.as_i64().ok()).unwrap_or(1).max(1) as f32, image.dict.get(b"Height").ok().and_then(|o| o.as_i64().ok()).unwrap_or(1).max(1) as f32);
                        let bounds = self.page_rect(&[apply(self.gs.ctm, 0.0, 0.0), apply(self.gs.ctm, w, 0.0), apply(self.gs.ctm, 0.0, h), apply(self.gs.ctm, w, h)]);
                        match sink.image(bounds, None) {
                            ImageDecision::Keep => out.push(op.clone()),
                            _ => {
                                self.blocked += 1;
                                out.push(op.clone());
                            }
                        }
                    }
                }
                "m" | "l" | "c" | "v" | "y" | "h" | "re" => {
                    if !path_has_ops {
                        path_start = out.len();
                        path_points.clear();
                        path_has_ops = true;
                    }
                    if name == "re" {
                        let numbers: Vec<f32> = operands.iter().take(4).map(|o| number(o).unwrap_or(0.0)).collect();
                        if numbers.len() == 4 {
                            let (x, y, w, h) = (numbers[0], numbers[1], numbers[2], numbers[3]);
                            for (px, py) in [(x, y), (x + w, y), (x, y + h), (x + w, y + h)] {
                                path_points.push(apply(self.gs.ctm, px, py));
                            }
                        }
                    } else {
                        for pair in operands.chunks(2) {
                            if pair.len() == 2 {
                                if let (Some(x), Some(y)) = (number(&pair[0]), number(&pair[1])) {
                                    path_points.push(apply(self.gs.ctm, x, y));
                                }
                            }
                        }
                    }
                    out.push(op.clone());
                }
                "S" | "s" | "f" | "F" | "f*" | "B" | "B*" | "b" | "b*" | "n" => {
                    if path_has_ops && name != "n" && !path_points.is_empty() {
                        let bounds = self.page_rect(&path_points);
                        if !sink.path(bounds) {
                            out.truncate(path_start);
                            changed = true;
                        } else {
                            out.push(op.clone());
                        }
                    } else {
                        out.push(op.clone());
                    }
                    path_has_ops = false;
                    path_points.clear();
                }
                _ => out.push(op.clone()),
            }
        }
        self.gs = saved_gs;
        self.text = saved_text;
        Ok(changed)
    }

    fn fill_color(&self, name: &str, operands: &[Object]) -> Option<[f32; 3]> {
        let values: Vec<f32> = operands.iter().take(4).map(|o| number(o).unwrap_or(0.0)).collect();
        match (name, values.as_slice()) {
            ("g", [gray, ..]) => Some([*gray, *gray, *gray]),
            ("rg", [r, g, b, ..]) => Some([*r, *g, *b]),
            ("k", [c, m, y, k]) => Some([(1.0 - c) * (1.0 - k), (1.0 - m) * (1.0 - k), (1.0 - y) * (1.0 - k)]),
            _ => None,
        }
    }

    /// Visits the elements of a show operation. Returns `None` when every glyph stays;
    /// otherwise the kept strings and the `TJ` adjustments that take the place of the
    /// removed glyphs, so the remaining glyphs keep their exact positions.
    fn filter_elements<S: Sink>(&mut self, elements: &[Object], sink: &mut S) -> Option<Vec<Piece>> {
        let font_id = self.text.font?;
        self.font(font_id)?;
        let step = self.fonts[&font_id].code_len;
        let mut pieces = Vec::new();
        let mut text: Vec<u8> = Vec::new();
        let mut dropped = false;
        // Width of the dropped glyphs since the last kept one, in 1/1000 em.
        let (mut gap, mut gap_spaces) = (0.0f32, 0.0f32);
        for element in elements {
            match element {
                Object::String(bytes, _) => {
                    let mut index = 0;
                    while index + step <= bytes.len() {
                        let code = if step == 2 { u32::from(bytes[index]) * 256 + u32::from(bytes[index + 1]) } else { u32::from(bytes[index]) };
                        let (keep, em, space) = {
                            let font = &self.fonts[&font_id];
                            let glyph = self.glyph_at(font, code, &bytes[index..index + step]);
                            (sink.glyph(&glyph), font.widths.of(code), step == 1 && bytes[index] == b' ')
                        };
                        if keep {
                            if gap != 0.0 || gap_spaces != 0.0 {
                                pieces.push(self.gap_piece(gap, gap_spaces));
                                gap = 0.0;
                                gap_spaces = 0.0;
                            }
                            text.extend_from_slice(&bytes[index..index + step]);
                        } else {
                            dropped = true;
                            if !text.is_empty() {
                                pieces.push(Piece::Text(std::mem::take(&mut text)));
                            }
                            gap += em;
                            if space {
                                gap_spaces += 1.0;
                            }
                        }
                        self.advance_tm(em, space);
                        index += step;
                    }
                }
                // `TJ` adjustments: thousandths of an em backwards.
                object => {
                    let em = -number(object).unwrap_or(0.0);
                    self.advance_tm(em, false);
                    if dropped {
                        if !text.is_empty() {
                            pieces.push(Piece::Text(std::mem::take(&mut text)));
                        }
                        pieces.push(Piece::Adjust(-em));
                    }
                }
            }
        }
        if !text.is_empty() {
            pieces.push(Piece::Text(text));
        }
        // A gap at the end keeps the following operators' starting position.
        if gap != 0.0 || gap_spaces != 0.0 {
            pieces.push(self.gap_piece(gap, gap_spaces));
        }
        dropped.then_some(pieces)
    }

    /// Moves the text matrix by a glyph of the given width in 1/1000 em.
    fn advance_tm(&mut self, em: f32, space: bool) {
        let tx = (em / 1000.0 * self.text.size + self.text.char_spacing + if space { self.text.word_spacing } else { 0.0 }) * self.text.scale / 100.0;
        self.tm = mul([1.0, 0.0, 0.0, 1.0, tx, 0.0], self.tm);
    }

    /// `TJ` adjustment (in 1/1000 em) that stands in for the dropped glyphs.
    fn gap_piece(&self, em: f32, spaces: f32) -> Piece {
        let word = if self.text.size > 0.0 { spaces * self.text.word_spacing * 1000.0 / self.text.size } else { 0.0 };
        Piece::Adjust(-em - word)
    }

    fn glyph_at(&self, font: &FontCtx<'_>, code: u32, raw: &[u8]) -> Glyph {
        let text_matrix = mul([self.text.size * self.text.scale / 100.0, 0.0, 0.0, self.text.size, 0.0, self.text.rise], mul(self.tm, self.gs.ctm));
        let (ox, oy) = apply(text_matrix, 0.0, 0.0);
        let advance = font.widths.of(code) / 1000.0;
        let (ex, ey) = apply(text_matrix, advance, 0.0);
        let (tx, ty) = apply(text_matrix, 0.0, font.ascent);
        let (_, by) = apply(text_matrix, 0.0, font.descent);
        let (px0, pbase) = self.geom.to_page_point(ox, oy);
        let (px1, _) = self.geom.to_page_point(ex, ey);
        // `top` is the ascent line, `bottom` the baseline, both counted from the top of the page.
        let (_, ptop) = self.geom.to_page_point(tx, ty);
        let _ = by;
        let text: String = font.encoding.bytes_to_string(raw).unwrap_or_default();
        Glyph { ch: text.chars().next().unwrap_or('\u{FFFD}'), x: px0, right: px1, top: ptop, bottom: pbase, size: self.text.size, fill: self.gs.fill, hidden: self.text.render == 3, bold: font.bold, italic: font.italic, font: font.name.clone() }
    }
}

/// One element of a rewritten show operation.
enum Piece {
    Text(Vec<u8>),
    /// `TJ` number, in 1/1000 em.
    Adjust(f32),
}

/// The content streams of a page, decoded order.
pub fn content_streams(doc: &Document, page: ObjectId) -> PdfResult<Vec<ObjectId>> {
    let mut ids = Vec::new();
    match doc.get_dictionary(page)?.get(b"Contents") {
        Ok(Object::Reference(id)) => ids.push(*id),
        Ok(Object::Array(items)) => ids.extend(items.iter().filter_map(|i| i.as_reference().ok())),
        _ => {}
    }
    Ok(ids)
}

/// Extracts the glyphs of a page in drawing order.
pub fn extract(doc: &Document, page: ObjectId, geom: &PageGeom) -> PdfResult<Vec<Glyph>> {
    let mut interpreter = Interpreter::new(doc, geom);
    let mut sink = Recording::default();
    interpreter.walk(page, &mut sink)?;
    Ok(sink.glyphs)
}

/// Plain text of a page: glyphs grouped into lines.
pub fn page_text(glyphs: &[Glyph]) -> String {
    let mut lines: Vec<(f32, String)> = Vec::new();
    let mut current: Option<(f32, String)> = None;
    let mut last_right = 0.0;
    for glyph in glyphs {
        let baseline = glyph.bottom;
        match &mut current {
            Some((line, text)) if (*line - baseline).abs() <= glyph.size * 0.6 => {
                if glyph.x - last_right > glyph.size * 0.25 {
                    text.push(' ');
                }
                text.push(glyph.ch);
                last_right = glyph.right;
            }
            _ => {
                if let Some((line, text)) = current.take() {
                    lines.push((line, text));
                }
                current = Some((baseline, glyph.ch.to_string()));
                last_right = glyph.right;
            }
        }
    }
    if let Some((line, text)) = current {
        lines.push((line, text));
    }
    lines.into_iter().map(|(_, text)| text).collect::<Vec<_>>().join("\n")
}

/// Groups glyphs into runs of adjacent characters: words with separators.
pub fn runs(glyphs: &[Glyph]) -> Vec<(usize, usize)> {
    let mut groups = Vec::new();
    let mut start = 0;
    for index in 1..glyphs.len() {
        let (previous, current) = (&glyphs[index - 1], &glyphs[index]);
        let same_line = (previous.bottom - current.bottom).abs() <= current.size.max(previous.size) * 0.6;
        let gap = current.x - previous.right;
        if !same_line || gap > current.size * 1.5 {
            groups.push((start, index));
            start = index;
        }
    }
    if start < glyphs.len() {
        groups.push((start, glyphs.len()));
    }
    groups
}

#[cfg(test)]
mod tests {
    use super::*;
    use lopdf::{dictionary, Stream};

    fn document(content: &str) -> (Document, ObjectId, PageGeom) {
        let mut doc = Document::with_version("1.4");
        let pages_id = doc.add_object(Object::Dictionary(dictionary! { "Type" => "Pages" }));
        let font = doc.add_object(Object::Dictionary(dictionary! { "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Helvetica", "Encoding" => "WinAnsiEncoding" }));
        let resources = dictionary! { "Font" => Object::Dictionary(dictionary! { "F1" => font }) };
        let stream = doc.add_object(Object::Stream(Stream::new(dictionary! {}, content.as_bytes().to_vec())));
        let page = doc.add_object(Object::Dictionary(dictionary! { "Type" => "Page", "Parent" => pages_id, "Contents" => stream, "Resources" => resources, "MediaBox" => vec![0.into(), 0.into(), 200.into(), 200.into()] }));
        doc.add_object(Object::Dictionary(dictionary! { "Type" => "Catalog", "Pages" => pages_id }));
        (doc, page, PageGeom { media: [0.0, 0.0, 200.0, 200.0], crop: [0.0, 0.0, 200.0, 200.0], unit: 1.0, rotation: 0 })
    }

    #[test]
    fn glyph_positions_follow_the_text_matrix() {
        let (doc, page, geom) = document("BT /F1 12 Tf 1 0 0 1 20 100 Tm (Hi) Tj ET");
        let glyphs = extract(&doc, page, &geom).unwrap();
        assert_eq!(glyphs.iter().map(|g| g.ch).collect::<String>(), "Hi");
        assert!((glyphs[0].x - 20.0).abs() < 0.01, "{:?}", glyphs[0]);
        assert!((glyphs[0].bottom - 100.0).abs() < 0.6, "{:?}", glyphs[0]);
        assert!((glyphs[1].x - 28.664).abs() < 0.6, "{:?}", glyphs[1]);
        assert_eq!(glyphs[0].font, "Helvetica");
    }

    #[test]
    fn dropped_glyphs_leave_the_stream() {
        use std::cell::RefCell;
        use std::rc::Rc;
        let (doc, page, geom) = document("BT /F1 12 Tf 20 100 Td (Hello) Tj ( world) Tj ET");
        let removed = Rc::new(RefCell::new(Vec::new()));
        struct RemoveLeft(Rc<RefCell<Vec<char>>>);
        impl Sink for RemoveLeft {
            fn glyph(&mut self, glyph: &Glyph) -> bool {
                if glyph.x < 30.0 {
                    self.0.borrow_mut().push(glyph.ch);
                    return false;
                }
                true
            }
        }
        let mut interpreter = Interpreter::new(&doc, &geom);
        let walk = interpreter.walk(page, &mut RemoveLeft(removed.clone())).unwrap();
        assert_eq!(removed.borrow().iter().collect::<String>(), "He");
        let encoded = Content { operations: walk.edits[0].operations.clone() }.encode().unwrap();
        let text = String::from_utf8(encoded).unwrap();
        assert!(text.contains("(llo)") && text.contains("( world) Tj"), "{text}");
        // The kept glyphs start where they started in the original stream.
        let before = extract(&doc, page, &geom).unwrap();
        let (doc, page, geom) = document(&text);
        let after = extract(&doc, page, &geom).unwrap();
        assert_eq!(after.iter().map(|g| g.ch).collect::<String>(), "llo world");
        for (kept, original) in after.iter().zip(before.iter().skip(2)) {
            assert!((kept.x - original.x).abs() < 0.01 && (kept.right - original.right).abs() < 0.01, "{kept:?} vs {original:?}");
        }
    }

    #[test]
    fn lines_become_text() {
        let glyphs = vec![
            Glyph { ch: 'а', x: 0.0, right: 6.0, top: 0.0, bottom: 10.0, size: 10.0, fill: None, hidden: false, bold: false, italic: false, font: String::new() },
            Glyph { ch: 'б', x: 6.0, right: 12.0, top: 0.0, bottom: 10.0, size: 10.0, fill: None, hidden: false, bold: false, italic: false, font: String::new() },
            Glyph { ch: 'в', x: 0.0, right: 6.0, top: 20.0, bottom: 30.0, size: 10.0, fill: None, hidden: false, bold: false, italic: false, font: String::new() },
        ];
        assert_eq!(page_text(&glyphs), "аб\nв");
        assert_eq!(runs(&glyphs), vec![(0, 2), (2, 3)]);
    }
}
