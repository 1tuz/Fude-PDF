//! True removal of content: glyphs are dropped from the content streams, images
//! covered by a region are rewritten or removed, paths inside a region are deleted.
//! This edits page content. Attachments and document-level metadata are out of scope.
use std::collections::{BTreeMap, BTreeSet};

use fude_core::{Rect, TextEdit};
use lopdf::content::{Content, Operation};
use lopdf::{Dictionary, Document, Object, ObjectId};

use crate::geom::PageGeom;
use crate::textops::{self, ImageDecision, Sink, Walk};
use crate::{layers, PdfError, PdfResult};

#[derive(Clone, Debug, Default, PartialEq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Report {
    pub removed_glyphs: usize,
    pub removed_images: usize,
    pub blanked_images: usize,
    pub removed_paths: usize,
    pub removed_annotations: usize,
    /// Elements that intersect a region but cannot be rewritten safely.
    pub blocked: usize,
    pub warnings: Vec<String>,
}

fn contains(outer: &Rect, inner: &Rect) -> bool {
    inner.x >= outer.x - 0.5 && inner.y >= outer.y - 0.5 && inner.right() <= outer.right() + 0.5 && inner.bottom() <= outer.bottom() + 0.5
}

struct RegionSink<'a> {
    regions: &'a [Rect],
    glyphs_only: bool,
    report: Report,
    removed: Vec<ObjectId>,
}

impl Sink for RegionSink<'_> {
    fn glyph(&mut self, glyph: &GlyphRect) -> bool {
        if self.regions.iter().any(|r| r.intersects(&glyph.rect())) {
            self.report.removed_glyphs += 1;
            return false;
        }
        true
    }

    fn path(&mut self, bounds: Rect) -> bool {
        if self.glyphs_only || !self.regions.iter().any(|r| r.intersects(&bounds)) {
            return true;
        }
        if self.regions.iter().any(|r| contains(r, &bounds)) {
            self.report.removed_paths += 1;
            return false;
        }
        self.report.blocked += 1;
        true
    }

    fn image(&mut self, bounds: Rect, xobject: Option<ObjectId>) -> ImageDecision {
        if self.glyphs_only || !self.regions.iter().any(|r| r.intersects(&bounds)) {
            return ImageDecision::Keep;
        }
        if self.regions.iter().any(|r| contains(r, &bounds)) {
            if let Some(id) = xobject { self.removed.push(id); }
            self.report.removed_images += 1;
            return ImageDecision::Remove;
        }
        match xobject {
            Some(_) => {
                self.report.blanked_images += 1;
                ImageDecision::Blank
            }
            None => {
                self.report.blocked += 1;
                ImageDecision::Keep
            }
        }
    }
}

/// `textops::Glyph` as seen by the sink (re-exported for the trait).
type GlyphRect = textops::Glyph;

fn reference_counts(doc: &Document) -> BTreeMap<ObjectId, usize> {
    let mut counts = BTreeMap::new();
    let mut visited = BTreeSet::new();
    let root = Object::Dictionary(doc.trailer.clone());
    let has_root = doc.trailer.has(b"Root");
    // In incomplete in-memory documents, count all references conservatively.
    let mut stack: Vec<&Object> = if has_root { vec![&root] } else { doc.objects.values().collect() };
    while let Some(object) = stack.pop() {
        match object {
            Object::Reference(id) => {
                *counts.entry(*id).or_default() += 1;
                if has_root && visited.insert(*id) {
                    if let Ok(value) = doc.get_object(*id) { stack.push(value); }
                }
            }
            Object::Array(items) => stack.extend(items.iter()),
            Object::Dictionary(dict) => stack.extend(dict.iter().map(|(_, value)| value)),
            Object::Stream(stream) => stack.extend(stream.dict.iter().map(|(_, value)| value)),
            _ => {}
        }
    }
    counts
}

fn write_operations(doc: &mut Document, stream: ObjectId, operations: &[Operation]) -> PdfResult<()> {
    let bytes = Content { operations: operations.to_vec() }.encode()?;
    let Object::Stream(object) = doc.get_object_mut(stream)? else { return Err(PdfError::new("internal", "Ожидался поток данных")) };
    object.set_content(bytes);
    object.dict.remove(b"Filter");
    object.dict.remove(b"DecodeParms");
    object.compress()?;
    Ok(())
}

/// Makes the page's `/Resources` and its `/XObject` dictionary private copies when
/// other objects refer to the same dictionaries.
fn own_xobjects(doc: &mut Document, page: ObjectId) -> PdfResult<Dictionary> {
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
    let xobjects = match resources.get(b"XObject") {
        Ok(Object::Dictionary(dict)) => dict.clone(),
        Ok(Object::Reference(id)) => doc.get_dictionary(*id)?.clone(),
        _ => Dictionary::new(),
    };
    resources.set("XObject", Object::Dictionary(xobjects.clone()));
    doc.get_dictionary_mut(page)?.set("Resources", Object::Dictionary(resources));
    Ok(xobjects)
}

/// Writes the edited streams back, cloning form XObjects that other pages share.
pub(crate) fn install_walk(doc: &mut Document, page: ObjectId, walk: &Walk) -> PdfResult<()> {
    let counts = reference_counts(doc);
    let edits: BTreeMap<ObjectId, Vec<Operation>> = walk.edits.iter().map(|e| (e.stream, e.operations.clone())).collect();
    let changed: BTreeSet<ObjectId> = walk.changed.iter().copied().collect();
    let parent: BTreeMap<ObjectId, (Option<ObjectId>, Vec<u8>)> = walk.aliases.iter().map(|(form, owner, name)| (*form, (*owner, name.clone()))).collect();
    let mut affected: BTreeSet<ObjectId> = BTreeSet::new();
    for form in changed.iter().filter(|id| parent.contains_key(id)) {
        let mut current = *form;
        while affected.insert(current) {
            match parent.get(&current) {
                Some((Some(owner), _)) => current = *owner,
                _ => break,
            }
        }
    }
    // Page streams.
    for stream in textops::content_streams(doc, page)? {
        if !changed.contains(&stream) {
            continue;
        }
        let target = if counts.get(&stream).copied().unwrap_or(0) > 1 {
            let Object::Stream(copy) = doc.get_object(stream)?.clone() else { continue };
            let id = doc.add_object(Object::Stream(copy));
            let contents = doc.get_dictionary(page)?.get(b"Contents").ok().cloned();
            let replaced = match contents {
                Some(Object::Array(items)) => Object::Array(items.into_iter().map(|i| if i.as_reference().is_ok_and(|r| r == stream) { Object::Reference(id) } else { i }).collect()),
                _ => Object::Reference(id),
            };
            doc.get_dictionary_mut(page)?.set("Contents", replaced);
            id
        } else {
            stream
        };
        write_operations(doc, target, &edits[&stream])?;
    }
    // Forms: clone the affected chain, deepest first, so other pages keep theirs.
    let mut mapping: BTreeMap<ObjectId, ObjectId> = BTreeMap::new();
    let mut order: Vec<ObjectId> = affected.iter().copied().collect();
    order.sort_by_key(|id| walk.aliases.iter().position(|(f, _, _)| f == id).unwrap_or(0));
    for form in order.iter().rev() {
        let Object::Stream(mut copy) = doc.get_object(*form)?.clone() else { continue };
        let mut resources = match copy.dict.get(b"Resources") {
            Ok(Object::Dictionary(dict)) => Some(dict.clone()),
            Ok(Object::Reference(id)) => doc.get_dictionary(*id).ok().cloned(),
            _ => None,
        };
        if let Some(resources) = resources.as_mut() {
            if let Ok(Object::Dictionary(xobjects)) = resources.get_mut(b"XObject") {
                for (_, value) in xobjects.iter_mut() {
                    if let Some(mapped) = value.as_reference().ok().and_then(|r| mapping.get(&r).copied()) {
                        *value = Object::Reference(mapped);
                    }
                }
            }
        }
        if let Some(resources) = resources {
            copy.dict.set("Resources", Object::Dictionary(resources));
        }
        let id = doc.add_object(Object::Stream(copy));
        mapping.insert(*form, id);
        if changed.contains(form) {
            write_operations(doc, id, &edits[form])?;
        }
    }
    if !mapping.is_empty() {
        let mut xobjects = own_xobjects(doc, page)?;
        for form in &order {
            if let Some((None, name)) = parent.get(form) {
                if let Some(id) = mapping.get(form) {
                    xobjects.set(name.clone(), Object::Reference(*id));
                }
            }
        }
        doc.get_dictionary_mut(page)?.get_mut(b"Resources")?.as_dict_mut()?.set("XObject", Object::Dictionary(xobjects));
    }
    Ok(())
}

/// Filters whose output is the sample data itself.
const LOSSLESS: [&[u8]; 5] = [b"FlateDecode", b"LZWDecode", b"RunLengthDecode", b"ASCIIHexDecode", b"ASCII85Decode"];

/// Pixels of an image XObject, decoded for rewriting.
struct Pixels {
    data: Vec<u8>,
    width: u32,
    height: u32,
    /// Bits per pixel: eight per component, or one for a stencil mask.
    bits: u32,
    components: usize,
    /// The image is a stencil: its bits tell where the current colour is painted.
    stencil: bool,
    /// The colour space the decoded samples belong to, when it is not the declared one.
    space: Option<Object>,
}

/// An image with the pixels of the regions blanked, and its mask likewise, ready to be stored.
struct Blanked {
    xobject: ObjectId,
    image: Pixels,
    /// The soft or stencil mask of the image: `(object, pixels, bits per pixel)`.
    mask: Option<(ObjectId, Vec<u8>, u32)>,
}

fn integer(dict: &Dictionary, key: &[u8]) -> Option<i64> {
    dict.get(key).ok().and_then(|value| value.as_i64().ok()).filter(|value| *value > 0)
}

/// The dictionary of a stream object.
fn stream_dict(doc: &Document, id: ObjectId) -> Option<&Dictionary> {
    match doc.objects.get(&id)? {
        Object::Stream(stream) => Some(&stream.dict),
        _ => None,
    }
}

/// The object a reference points to; anything else is returned as it is.
fn resolve<'a>(doc: &'a Document, object: &'a Object) -> &'a Object {
    object.as_reference().ok().and_then(|id| doc.objects.get(&id)).unwrap_or(object)
}

/// Components of the colour spaces read as stored: device, calibrated and ICC-based.
fn plain_components(doc: &Document, space: &Object) -> Option<usize> {
    match resolve(doc, space) {
        Object::Name(name) => match name.as_slice() {
            b"DeviceGray" | b"CalGray" => Some(1),
            b"DeviceRGB" | b"CalRGB" => Some(3),
            b"DeviceCMYK" => Some(4),
            _ => None,
        },
        Object::Array(items) => {
            if !items.first()?.as_name().is_ok_and(|name| name == b"ICCBased") {
                return None;
            }
            let profile = &resolve(doc, items.get(1)?).as_stream().ok()?.dict;
            // Without `/N` an ICC profile counts as three components.
            let components = integer(profile, b"N").unwrap_or(3);
            matches!(components, 1 | 3 | 4).then_some(components as usize)
        }
        _ => None,
    }
}

/// Stored samples of white in a plain colour space.
fn white(components: usize) -> [u8; 4] {
    let mut samples = [0u8; 4];
    if components < 4 {
        samples[..components].fill(255);
    }
    samples
}

/// Whether `/Decode` inverts every component; `None` for any other mapping of the samples.
fn inversions(dict: &Dictionary, components: usize) -> Option<Vec<bool>> {
    let Ok(Object::Array(items)) = dict.get(b"Decode") else { return Some(vec![false; components]) };
    if items.len() != components * 2 {
        return None;
    }
    items.chunks(2).map(|pair| match (crate::number(&pair[0]), crate::number(&pair[1])) {
        (Some(0.0), Some(1.0)) => Some(false),
        (Some(1.0), Some(0.0)) => Some(true),
        _ => None,
    }).collect()
}

/// The samples a lossless filter chain holds; `None` unless there are exactly as many as the image declares.
fn lossless(stream: &lopdf::Stream, expected: usize) -> PdfResult<Option<Vec<u8>>> {
    let data = stream.get_plain_content_with_limit(expected)?;
    Ok((data.len() == expected).then_some(data))
}

/// Eight-bit grey or colour samples of a JPEG; `None` for a JPEG the decoder rejects
/// or one of another size than declared.
fn jpeg_samples(data: &[u8], width: u32, height: u32) -> PdfResult<Option<(Vec<u8>, usize)>> {
    use image::GenericImageView;
    let Ok(image) = image::load_from_memory_with_format(data, image::ImageFormat::Jpeg) else { return Ok(None) };
    if image.dimensions() != (width, height) {
        return Ok(None);
    }
    Ok(Some(if image.color().has_color() { (image.into_rgb8().into_raw(), 3) } else { (image.into_luma8().into_raw(), 1) }))
}

fn device_space(components: usize) -> &'static [u8] {
    if components == 1 { b"DeviceGray" } else { b"DeviceRGB" }
}

/// Decodes the pixels of an image XObject for rewriting. `None` when the image has to be
/// left alone: a filter, colour space or sample width the engine does not read, or a
/// `/Decode` array that does more than inverting components.
fn decode(doc: &Document, id: ObjectId) -> PdfResult<Option<Pixels>> {
    let Object::Stream(stream) = doc.get_object(id)? else { return Ok(None) };
    let dict = &stream.dict;
    let (Some(width), Some(height)) = (integer(dict, b"Width"), integer(dict, b"Height")) else { return Ok(None) };
    let (width, height) = (width as u32, height as u32);
    if u64::from(width) * u64::from(height) > crate::images::MAX_IMAGE_PIXELS {
        return Ok(None);
    }
    let declared = integer(dict, b"BitsPerComponent").unwrap_or(1) as u32;
    let filters: Vec<&[u8]> = match dict.get(b"Filter") {
        Ok(Object::Array(items)) => items.iter().filter_map(|item| item.as_name().ok()).collect(),
        Ok(Object::Name(name)) => vec![name.as_slice()],
        _ => Vec::new(),
    };
    let coded = filters == [b"DCTDecode".as_slice()];
    if !coded && !filters.iter().all(|filter| LOSSLESS.contains(filter)) {
        return Ok(None);
    }
    let stored = |bits: u32, components: usize| {
        let expected = height as usize * (width as usize * components * bits as usize).div_ceil(8);
        lossless(stream, expected)
    };
    if dict.get(b"ImageMask").ok().and_then(|value| value.as_bool().ok()) == Some(true) {
        if declared != 1 || coded || dict.has(b"ColorSpace") {
            return Ok(None);
        }
        let pixels = stored(1, 1)?.map(|data| Pixels { data, width, height, bits: 1, components: 1, stencil: true, space: None });
        return Ok(pixels);
    }
    let Ok(space) = dict.get(b"ColorSpace") else { return Ok(None) };
    let indexed = match resolve(doc, space) {
        Object::Array(items) if items.first().is_some_and(|item| item.as_name().is_ok_and(|name| name == b"Indexed")) => Some(items.clone()),
        _ => None,
    };
    let Some(items) = indexed else {
        let Some(components) = plain_components(doc, space) else { return Ok(None) };
        if declared != 8 {
            return Ok(None);
        }
        let (data, components, replacement) = if coded {
            let Some((data, decoded)) = jpeg_samples(&stream.content, width, height)? else { return Ok(None) };
            // A JPEG of four components is a CMYK one, and the decoder hands back colour.
            (data, decoded, (decoded != components).then(|| Object::Name(device_space(decoded).to_vec())))
        } else {
            let Some(data) = stored(8, components)? else { return Ok(None) };
            (data, components, None)
        };
        return Ok(Some(Pixels { data, width, height, bits: 8, components, stencil: false, space: replacement }));
    };
    // `[/Indexed base hival lookup]`: every index becomes the samples of its colour in the base space.
    if !matches!(declared, 1 | 2 | 4 | 8) {
        return Ok(None);
    }
    let (Some(base_object), Some(high_object), Some(table)) = (items.get(1), items.get(2), items.get(3)) else { return Ok(None) };
    let Some(base) = plain_components(doc, base_object) else { return Ok(None) };
    let Some(high) = high_object.as_i64().ok().filter(|value| (0..=255).contains(value)) else { return Ok(None) };
    let mut table = match resolve(doc, table) {
        Object::String(bytes, _) => bytes.clone(),
        Object::Stream(stream) => stream.get_plain_content_with_limit(256 * base)?,
        _ => return Ok(None),
    };
    // Indices above the table read as white.
    table.resize((high as usize + 1) * base, 255);
    let indices = if coded {
        let Some((data, decoded)) = jpeg_samples(&stream.content, width, height)? else { return Ok(None) };
        if decoded != 1 {
            return Ok(None);
        }
        data
    } else {
        let Some(data) = stored(declared, 1)? else { return Ok(None) };
        data
    };
    let row_bytes = (width as usize * declared as usize).div_ceil(8);
    let mut data = Vec::with_capacity(width as usize * height as usize * base);
    for y in 0..height as usize {
        for x in 0..width as usize {
            let bit = y * row_bytes * 8 + x * declared as usize;
            let index = (u32::from(indices.get(bit / 8).copied().unwrap_or(0)) >> (8 - declared - bit as u32 % 8)) & ((1 << declared) - 1);
            let start = index.min(high as u32) as usize * base;
            data.extend_from_slice(&table[start..start + base]);
        }
    }
    Ok(Some(Pixels { data, width, height, bits: 8, components: base, stencil: false, space: Some(base_object.clone()) }))
}

/// Writes `blank` over every pixel the test accepts; returns whether there were any.
fn blank_pixels(image: &mut Pixels, hits: impl Fn(u32, u32) -> bool, blank: &[u8]) -> bool {
    let row_bytes = (image.width as usize * image.components * image.bits as usize).div_ceil(8);
    let mut touched = false;
    for y in 0..image.height {
        for x in 0..image.width {
            if !hits(x, y) {
                continue;
            }
            touched = true;
            if image.bits == 8 {
                let at = (y as usize * image.width as usize + x as usize) * image.components;
                image.data[at..at + image.components].copy_from_slice(blank);
            } else {
                let (byte, bit) = (y as usize * row_bytes + x as usize / 8, 7 - x % 8);
                if blank[0] == 0 {
                    image.data[byte] &= !(1 << bit);
                } else {
                    image.data[byte] |= 1 << bit;
                }
            }
        }
    }
    touched
}

/// Stores rewritten pixels as a deflate-compressed image, dropping the filters they were decoded with.
fn store(doc: &mut Document, id: ObjectId, data: Vec<u8>, space: Option<Object>, bits: u32) -> PdfResult<()> {
    let Object::Stream(stream) = doc.get_object_mut(id)? else { return Err(PdfError::new("internal", "Ожидался поток данных")) };
    stream.set_plain_content(data);
    if let Some(space) = space {
        stream.dict.set("ColorSpace", space);
    }
    stream.dict.set("BitsPerComponent", bits as i64);
    stream.dict.remove(b"Filter");
    stream.dict.remove(b"DecodeParms");
    stream.compress()?;
    Ok(())
}

impl Blanked {
    fn write(self, doc: &mut Document) -> PdfResult<()> {
        store(doc, self.xobject, self.image.data, self.image.space, self.image.bits)?;
        if let Some((id, data, bits)) = self.mask {
            store(doc, id, data, None, bits)?;
        }
        Ok(())
    }
}

/// Blanks the pixels of an image that fall inside the regions, and the same pixels of its
/// soft or stencil mask. `None` when the image may not be rewritten.
fn blanked_image(doc: &Document, xobject: ObjectId, matrix: [f32; 6], geom: &PageGeom, regions: &[Rect]) -> PdfResult<Option<Blanked>> {
    let Some(mut image) = decode(doc, xobject)? else { return Ok(None) };
    let Some(dict) = stream_dict(doc, xobject) else { return Ok(None) };
    let Some(inverted) = inversions(dict, image.components) else { return Ok(None) };
    let blank: Vec<u8> = if image.stencil {
        vec![if inverted[0] { 0 } else { 0xFF }]
    } else {
        white(image.components).iter().zip(&inverted).map(|(sample, inverted)| *sample ^ if *inverted { 0xFF } else { 0 }).collect()
    };
    // PDF image rows start at the top, while the placement matrix starts at the bottom.
    // Include edge pixels whose footprint touches the selected region.
    let hits = |width: u32, height: u32| {
        let dx = (matrix[0].abs() / width as f32 + matrix[2].abs() / height as f32) / (2.0 * geom.unit);
        let dy = (matrix[1].abs() / width as f32 + matrix[3].abs() / height as f32) / (2.0 * geom.unit);
        move |x: u32, y: u32| {
            let (ux, uy) = textops::apply(matrix, (x as f32 + 0.5) / width as f32, 1.0 - (y as f32 + 0.5) / height as f32);
            let (px, py) = geom.to_page_point(ux, uy);
            regions.iter().any(|r| px + dx > r.x && px - dx < r.right() && py + dy > r.y && py - dy < r.bottom())
        }
    };
    let inside = hits(image.width, image.height);
    blank_pixels(&mut image, inside, &blank);
    let mut mask = None;
    for key in [b"SMask".as_slice(), b"Mask"] {
        match dict.get(key) {
            Ok(Object::Reference(id)) => {
                let Some(mut cover) = decode(doc, *id)? else { return Ok(None) };
                let Some(cover_dict) = stream_dict(doc, *id) else { return Ok(None) };
                if cover_dict.has(b"SMask") || cover_dict.has(b"Mask") {
                    return Ok(None);
                }
                let Some(cover_inverted) = inversions(cover_dict, 1) else { return Ok(None) };
                let inverted = match (cover.stencil, cover.components, cover.space.is_some()) {
                    (true, 1, false) => cover_inverted[0],
                    (false, 1, false) if key == b"SMask".as_slice() && !cover_inverted[0] => false,
                    _ => return Ok(None),
                };
                // The region becomes opaque white, so nothing under the image comes to light.
                let blank = if cover.stencil { vec![if inverted { 0 } else { 0xFF }] } else { vec![0xFF] };
                let bits = cover.bits;
                let inside = hits(cover.width, cover.height);
                blank_pixels(&mut cover, inside, &blank);
                mask = Some((*id, cover.data, bits));
            }
            // Colour keys of a `Mask` array carry no picture: they stay.
            Ok(Object::Null) | Err(_) => {}
            Ok(Object::Array(_)) if key == b"Mask".as_slice() => {}
            _ => return Ok(None),
        }
    }
    Ok(Some(Blanked { xobject, image, mask }))
}

// Only rewrite a direct, single-use image. Shared resources could otherwise
// disclose the original pixels or change another page without the user's consent.
fn private_images(doc: &Document, page: ObjectId, geom: &PageGeom, ids: &[ObjectId]) -> PdfResult<bool> {
    let counts = reference_counts(doc);
    let private = |entry: &Object| match entry {
        Object::Reference(id) => counts.get(id) == Some(&1),
        Object::Dictionary(_) => true,
        _ => false,
    };
    let Ok(resources) = doc.get_dictionary(page)?.get(b"Resources") else { return Ok(false) };
    if !private(resources) { return Ok(false); }
    let Ok(objects) = doc.dereference(resources)?.1.as_dict()?.get(b"XObject") else { return Ok(false) };
    if !private(objects) { return Ok(false); }
    let objects = doc.dereference(objects)?.1.as_dict()?;
    let placed = textops::placed_images(doc, page, geom)?;
    Ok(ids.iter().all(|id| counts.get(id) == Some(&1)
        && objects.iter().any(|(_, value)| value.as_reference().ok() == Some(*id))
        && placed.iter().filter(|item| item.xobject == textops::pack_id(*id)).count() == 1))
}

/// Removes everything inside the regions of a page.
pub fn apply(doc: &mut Document, page: ObjectId, geom: &PageGeom, regions: &[Rect]) -> PdfResult<Report> {
    let mut sink = RegionSink { regions, glyphs_only: false, report: Report::default(), removed: Vec::new() };
    let mut interpreter = textops::Interpreter::new(doc, geom);
    let walk = interpreter.walk(page, &mut sink)?;
    let mut report = sink.report;
    report.blocked += walk.blocked;
    let ids: Vec<_> = sink.removed.iter().copied().chain(walk.blanks.iter().map(|(id, _)| *id)).collect();
    if !ids.is_empty() && !private_images(doc, page, geom, &ids)? {
        report.blocked += 1;
    }
    // Every image is decoded before the page is touched, so a refusal leaves it as it was.
    let mut blanked = Vec::new();
    for (xobject, matrix) in &walk.blanks {
        match blanked_image(doc, *xobject, *matrix, geom, regions)? {
            Some(image) => blanked.push(image),
            None => report.blocked += 1,
        }
    }
    if !blanked.is_empty() {
        // A mask shared with another image would take the blanking to that image too.
        let counts = reference_counts(doc);
        if blanked.iter().filter_map(|image| image.mask.as_ref()).any(|(id, ..)| counts.get(id) != Some(&1)) {
            report.blocked += 1;
        }
    }
    if report.blocked > 0 {
        return Ok(report);
    }
    install_walk(doc, page, &walk)?;
    if !sink.removed.is_empty() {
        let mut objects = own_xobjects(doc, page)?;
        let names: Vec<_> = objects.iter().filter_map(|(name, value)| {
            value.as_reference().ok().filter(|id| sink.removed.contains(id)).map(|_| name.clone())
        }).collect();
        for name in names { objects.remove(&name); }
        doc.get_dictionary_mut(page)?.get_mut(b"Resources")?.as_dict_mut()?.set("XObject", objects);
    }
    for image in blanked {
        image.write(doc)?;
    }
    report.removed_annotations = remove_annotations(doc, page, geom, regions);
    // Thumbnails are small images of the page and would keep the removed content.
    doc.get_dictionary_mut(page)?.remove(b"Thumb");
    Ok(report)
}

/// Makes the page draw the XObject `name` where it drew `occurrence`-th copy of
/// `xobject`. Returns `false` when the page does not draw it itself.
pub fn replace_image(doc: &mut Document, page: ObjectId, geom: &PageGeom, xobject: ObjectId, occurrence: u32, name: &[u8]) -> PdfResult<bool> {
    struct Replace { xobject: ObjectId, occurrence: u32, name: Vec<u8>, done: bool }
    impl textops::Sink for Replace {
        fn replace(&mut self, _bounds: Rect, xobject: ObjectId, occurrence: u32) -> Option<Vec<u8>> {
            if xobject == self.xobject && occurrence == self.occurrence {
                self.done = true;
                Some(self.name.clone())
            } else {
                None
            }
        }
    }
    let mut sink = Replace { xobject, occurrence, name: name.to_vec(), done: false };
    let mut interpreter = textops::Interpreter::new(doc, geom);
    let walk = interpreter.walk(page, &mut sink)?;
    if sink.done {
        install_walk(doc, page, &walk)?;
    }
    Ok(sink.done)
}

/// Removes glyphs inside the edit regions; replacement text is drawn by the layer.
pub fn replace_text(doc: &mut Document, page: ObjectId, geom: &PageGeom, edits: &[TextEdit]) -> PdfResult<()> {
    let regions: Vec<Rect> = edits.iter().map(|e| e.region).collect();
    let mut sink = RegionSink { regions: &regions, glyphs_only: true, report: Report::default(), removed: Vec::new() };
    let mut interpreter = textops::Interpreter::new(doc, geom);
    let walk = interpreter.walk(page, &mut sink)?;
    if !walk.changed.is_empty() {
        install_walk(doc, page, &walk)?;
    }
    Ok(())
}

/// Annotations touching the regions, with their popups.
fn remove_annotations(doc: &mut Document, page: ObjectId, geom: &PageGeom, regions: &[Rect]) -> usize {
    let mut doomed: Vec<ObjectId> = Vec::new();
    for annot in layers::page_annotation_ids(doc, page) {
        let Ok(dict) = doc.get_dictionary(annot) else { continue };
        let Some(rect) = dict.get(b"Rect").ok().and_then(crate::pdf_rect) else { continue };
        let rect = geom.to_page_rect(rect);
        if regions.iter().any(|r| r.intersects(&rect)) {
            doomed.push(annot);
            if let Ok(popup) = dict.get(b"Popup").and_then(Object::as_reference) {
                doomed.push(popup);
            }
        }
    }
    let count = doomed.len();
    if count > 0 {
        if let Ok(items) = layers::annots_array_mut(doc, page) {
            items.retain(|item| item.as_reference().ok().is_none_or(|id| !doomed.contains(&id)));
        }
        for id in doomed {
            doc.objects.remove(&id);
        }
    }
    count
}

#[cfg(test)]
mod tests {
    use super::*;
    use lopdf::dictionary;

    fn document(content: &str) -> (Document, ObjectId, PageGeom) {
        let mut doc = Document::with_version("1.4");
        let pages_id = doc.add_object(Object::Dictionary(dictionary! { "Type" => "Pages" }));
        let font = doc.add_object(Object::Dictionary(dictionary! { "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Helvetica", "Encoding" => "WinAnsiEncoding" }));
        let resources = dictionary! { "Font" => Object::Dictionary(dictionary! { "F1" => font }) };
        let stream = doc.add_object(Object::Stream(lopdf::Stream::new(dictionary! {}, content.as_bytes().to_vec())));
        let page = doc.add_object(Object::Dictionary(dictionary! { "Type" => "Page", "Parent" => pages_id, "Contents" => stream, "Resources" => resources, "MediaBox" => vec![0.into(), 0.into(), 200.into(), 200.into()] }));
        doc.add_object(Object::Dictionary(dictionary! { "Type" => "Catalog", "Pages" => pages_id }));
        (doc, page, PageGeom { media: [0.0, 0.0, 200.0, 200.0], crop: [0.0, 0.0, 200.0, 200.0], unit: 1.0, rotation: 0 })
    }

    fn page_text(doc: &Document, page: ObjectId, geom: &PageGeom) -> String {
        textops::page_text(&textops::extract(doc, page, geom).unwrap())
    }

    #[test]
    fn glyphs_inside_a_region_are_gone_from_the_stream() {
        let (mut doc, page, geom) = document("BT /F1 12 Tf 20 100 Td (Visible) Tj (Secret) Tj (Tail) Tj ET");
        let report = apply(&mut doc, page, &geom, &[Rect { x: 55.4, y: 88.0, w: 34.5, h: 14.0 }]).unwrap();
        assert_eq!(report.blocked, 0);
        assert!(report.removed_glyphs > 0, "{report:?}");
        assert_eq!(page_text(&doc, page, &geom), "Visible Tail", "the gap left by the removed word stays");
        let content = doc.get_page_content(page);
        let text = String::from_utf8_lossy(&content).into_owned();
        assert!(!text.contains("Secret"), "{text}");
    }

    #[test]
    fn paths_inside_a_region_are_removed_and_partial_paths_block() {
        let (mut doc, page, geom) = document("1 0 0 RG 2 w 10 10 30 30 re S 100 100 20 20 re S");
        let report = apply(&mut doc, page, &geom, &[Rect { x: 95.0, y: 79.0, w: 30.0, h: 22.0 }]).unwrap();
        assert_eq!((report.removed_paths, report.blocked), (1, 0));
        let content = doc.get_page_content(page);
        let text = String::from_utf8_lossy(&content).into_owned();
        assert!(text.contains("10 10 30 30 re") && !text.contains("100 100 20 20 re"), "{text}");
        let (mut doc, page, geom) = document("1 0 0 RG 2 w 10 10 30 30 re S");
        let report = apply(&mut doc, page, &geom, &[Rect { x: 25.0, y: 170.0, w: 30.0, h: 30.0 }]).unwrap();
        assert_eq!(report.blocked, 1);
        assert!(String::from_utf8_lossy(&doc.get_page_content(page)).contains("10 10 30 30 re"));
    }

    #[test]
    fn redacting_image_edits_top_rows_and_drops_unused_resource() {
        let (mut doc, page, geom) = document("q 100 0 0 100 0 100 cm /Im0 Do Q");
        let id = doc.add_object(lopdf::Stream::new(dictionary! {
            "Type" => "XObject", "Subtype" => "Image", "Width" => 2, "Height" => 2,
            "ColorSpace" => "DeviceGray", "BitsPerComponent" => 8
        }, vec![1, 2, 3, 4]));
        doc.get_dictionary_mut(page).unwrap().set("Resources", dictionary! { "XObject" => dictionary! { "Im0" => id } });
        let mut rect = Rect { x: 0.0, y: 0.0, w: 100.0, h: 49.0 };
        assert_eq!(apply(&mut doc, page, &geom, &[rect]).unwrap().blocked, 0);
        assert_eq!(doc.get_object(id).unwrap().as_stream().unwrap().get_plain_content().unwrap(), vec![255,255,3,4]);
        rect.h = 100.0;
        assert_eq!(apply(&mut doc, page, &geom, &[rect]).unwrap().blocked, 0);
        assert!(!own_xobjects(&mut doc, page).unwrap().has(b"Im0"));
    }

    #[test]
    fn replaced_image_fills_the_place_of_the_old_one() {
        use lopdf::{dictionary, Stream};
        let (mut doc, page, geom) = document("q 100 0 0 50 20 100 cm /Im0 Do Q q 10 0 0 10 150 20 cm /Im1 Do Q q 10 0 0 10 150 20 cm /Im1 Do Q");
        let image = |doc: &mut Document, width: i64| doc.add_object(Object::Stream(Stream::new(dictionary! { "Type" => "XObject", "Subtype" => "Image", "Width" => width, "Height" => 1, "ColorSpace" => "DeviceGray", "BitsPerComponent" => 8 }, vec![0])));
        let (first, second) = (image(&mut doc, 2), image(&mut doc, 3));
        doc.get_dictionary_mut(page).unwrap().set("Resources", dictionary! { "XObject" => dictionary! { "Im0" => first, "Im1" => second } });
        let listed = textops::placed_images(&doc, page, &geom).unwrap();
        assert_eq!(listed.len(), 3, "{listed:?}");
        assert_eq!((listed[0].x, listed[0].y, listed[0].w, listed[0].h), (20.0, 50.0, 100.0, 50.0));
        assert_eq!((listed[2].xobject, listed[2].occurrence), (textops::pack_id(second), 1));
        let third = image(&mut doc, 9);
        doc.get_dictionary_mut(page).unwrap().get_mut(b"Resources").unwrap().as_dict_mut().unwrap().set("XObject", dictionary! { "Im0" => first, "Im1" => second, "FudeImNew" => third });
        assert!(replace_image(&mut doc, page, &geom, second, 1, b"FudeImNew").unwrap());
        let content = String::from_utf8_lossy(&doc.get_page_content(page)).into_owned();
        assert_eq!(content.matches("/Im1 Do").count(), 1, "{content}");
        assert!(content.contains("/FudeImNew Do"), "{content}");
        assert!(!replace_image(&mut doc, page, &geom, second, 7, b"FudeImNew").unwrap());
    }

    #[test]
    fn text_replacement_keeps_everything_else() {
        let (mut doc, page, geom) = document("BT /F1 12 Tf 20 100 Td (Old) Tj 0 -20 Td (Keep) Tj ET 0 0 1 rg 10 10 30 30 re f");
        replace_text(&mut doc, page, &geom, &[TextEdit { region: Rect { x: 19.0, y: 88.0, w: 20.0, h: 14.0 }, replacement: None, continuation: Vec::new() }]).unwrap();
        assert_eq!(page_text(&doc, page, &geom), "Keep");
        assert!(String::from_utf8_lossy(&doc.get_page_content(page)).contains("30 30 re"));
    }
    fn image(doc: &mut Document, dict: Dictionary, data: Vec<u8>) -> ObjectId {
        doc.add_object(Object::Stream(lopdf::Stream::new(dict, data)))
    }

    fn place(doc: &mut Document, page: ObjectId, images: &[(&[u8], ObjectId)]) {
        let mut xobjects = Dictionary::new();
        for (name, id) in images {
            xobjects.set(*name, Object::Reference(*id));
        }
        let resources = doc.get_dictionary_mut(page).unwrap().get_mut(b"Resources").unwrap().as_dict_mut().unwrap();
        resources.set("XObject", xobjects);
    }

    fn samples(doc: &Document, id: ObjectId) -> Vec<u8> {
        doc.get_object(id).unwrap().as_stream().unwrap().get_plain_content().unwrap()
    }

    #[test]
    fn plain_images_of_common_colour_spaces_are_blanked() {
        // Four components: paper is four zero samples, whether device CMYK or an ICC profile.
        let (mut doc, page, geom) = document("q 50 0 0 100 0 100 cm /Im0 Do Q q 50 0 0 100 50 100 cm /Im1 Do Q");
        let profile = image(&mut doc, dictionary! { "N" => 4 }, Vec::new());
        let cmyk = image(&mut doc, dictionary! { "Type" => "XObject", "Subtype" => "Image", "Width" => 2, "Height" => 2, "ColorSpace" => "DeviceCMYK", "BitsPerComponent" => 8 }, (0..16).collect());
        let icc = image(&mut doc, dictionary! { "Type" => "XObject", "Subtype" => "Image", "Width" => 2, "Height" => 2, "ColorSpace" => vec![Object::Name(b"ICCBased".to_vec()), Object::Reference(profile)], "BitsPerComponent" => 8 }, (0..16).collect());
        place(&mut doc, page, &[(b"Im0", cmyk), (b"Im1", icc)]);
        let top = [Rect { x: 0.0, y: 0.0, w: 100.0, h: 49.0 }];
        assert_eq!(apply(&mut doc, page, &geom, &top).unwrap().blocked, 0);
        assert_eq!(samples(&doc, cmyk), vec![0; 8].into_iter().chain(8..16).collect::<Vec<u8>>());
        assert_eq!(samples(&doc, icc), vec![0; 8].into_iter().chain(8..16).collect::<Vec<u8>>(), "the ICC space stays and its samples are read as stored");
        assert_eq!(doc.get_object(icc).unwrap().as_stream().unwrap().dict.get(b"ColorSpace").unwrap().as_array().unwrap()[1], Object::Reference(profile), "the profile stays attached");
        // An indexed image expands to its base space.
        let (mut doc, page, geom) = document("q 100 0 0 100 0 100 cm /Im0 Do Q");
        let indexed = image(&mut doc, dictionary! { "Type" => "XObject", "Subtype" => "Image", "Width" => 4, "Height" => 1, "ColorSpace" => vec![Object::Name(b"Indexed".to_vec()), Object::Name(b"DeviceRGB".to_vec()), Object::Integer(1), Object::String(vec![255, 0, 0, 0, 255, 0], lopdf::StringFormat::Literal)], "BitsPerComponent" => 8 }, vec![0, 1, 1, 0]);
        place(&mut doc, page, &[(b"Im0", indexed)]);
        let left = [Rect { x: 0.0, y: 0.0, w: 49.0, h: 100.0 }];
        assert_eq!(apply(&mut doc, page, &geom, &left).unwrap().blocked, 0);
        assert_eq!(samples(&doc, indexed), vec![255, 255, 255, 255, 255, 255, 0, 255, 0, 255, 0, 0], "the two pixels the region reaches are paper");
        let Object::Stream(stream) = doc.get_object(indexed).unwrap() else { panic!("not a stream") };
        assert_eq!(stream.dict.get(b"ColorSpace").unwrap(), &Object::Name(b"DeviceRGB".to_vec()));
        // An inverted decode array keeps its meaning: white is stored as zero.
        let inverted = image(&mut doc, dictionary! { "Type" => "XObject", "Subtype" => "Image", "Width" => 2, "Height" => 2, "ColorSpace" => "CalRGB", "BitsPerComponent" => 8, "Decode" => vec![1.into(), 0.into(), 0.into(), 1.into(), 1.into(), 0.into()] }, vec![9; 12]);
        place(&mut doc, page, &[(b"Im0", inverted)]);
        assert_eq!(apply(&mut doc, page, &geom, &top).unwrap().blocked, 0);
        assert_eq!(samples(&doc, inverted), vec![0, 255, 0, 0, 255, 0, 9, 9, 9, 9, 9, 9]);
    }

    #[test]
    fn a_jpeg_with_an_icc_profile_is_decoded_and_blanked() {
        let picture = image::RgbImage::from_fn(8, 8, |x, y| image::Rgb([(x * 30) as u8, (y * 30) as u8, 128]));
        let mut coded = std::io::Cursor::new(Vec::new());
        image::DynamicImage::ImageRgb8(picture).write_to(&mut coded, image::ImageFormat::Jpeg).unwrap();
        let coded = coded.into_inner();
        let decoded = image::load_from_memory_with_format(&coded, image::ImageFormat::Jpeg).unwrap().into_rgb8().into_raw();
        let (mut doc, page, geom) = document("q 80 0 0 80 0 100 cm /Im0 Do Q");
        let profile = image(&mut doc, dictionary! { "N" => 3 }, Vec::new());
        let scan = image(&mut doc, dictionary! { "Type" => "XObject", "Subtype" => "Image", "Width" => 8, "Height" => 8, "ColorSpace" => vec![Object::Name(b"ICCBased".to_vec()), Object::Reference(profile)], "BitsPerComponent" => 8, "Filter" => "DCTDecode" }, coded);
        place(&mut doc, page, &[(b"Im0", scan)]);
        // The picture sits at 20..100 from the top of the page: the region covers its upper half.
        let report = apply(&mut doc, page, &geom, &[Rect { x: 0.0, y: 19.0, w: 80.0, h: 42.0 }]).unwrap();
        assert_eq!((report.blocked, report.blanked_images), (0, 1), "{report:?}");
        let after = samples(&doc, scan);
        assert_eq!(after.len(), decoded.len());
        // Half of the rows lie in the region; the row whose edge touches it goes too.
        assert!(after[..5 * 8 * 3].iter().all(|sample| *sample == 255), "the rows of the region are paper");
        assert_eq!(after[5 * 8 * 3..], decoded[5 * 8 * 3..], "the rest of the scan keeps its pixels");
        let Object::Stream(stream) = doc.get_object(scan).unwrap() else { panic!("not a stream") };
        assert_eq!(stream.dict.get(b"Filter").unwrap().as_name().unwrap(), b"FlateDecode");
        assert!(stream.dict.get(b"ColorSpace").unwrap().as_array().is_ok(), "the profile stays attached");
        assert!(!stream.dict.has(b"DecodeParms"));
    }

    #[test]
    fn the_masks_of_an_image_are_blanked_with_it() {
        // A soft mask: the region becomes opaque, so nothing under the image comes to light.
        let (mut doc, page, geom) = document("q 100 0 0 100 0 100 cm /Im0 Do Q");
        let alpha = image(&mut doc, dictionary! { "Type" => "XObject", "Subtype" => "Image", "Width" => 2, "Height" => 2, "ColorSpace" => "DeviceGray", "BitsPerComponent" => 8 }, vec![10, 20, 30, 40]);
        let photo = image(&mut doc, dictionary! { "Type" => "XObject", "Subtype" => "Image", "Width" => 2, "Height" => 2, "ColorSpace" => "DeviceRGB", "BitsPerComponent" => 8, "SMask" => alpha }, (0..12).collect());
        place(&mut doc, page, &[(b"Im0", photo)]);
        let top = [Rect { x: 0.0, y: 0.0, w: 100.0, h: 49.0 }];
        assert_eq!(apply(&mut doc, page, &geom, &top).unwrap().blocked, 0);
        assert_eq!(samples(&doc, photo), vec![255, 255, 255, 255, 255, 255, 6, 7, 8, 9, 10, 11]);
        assert_eq!(samples(&doc, alpha), vec![255, 255, 30, 40]);
        // A stencil: one bit per pixel, set where nothing may be painted.
        let (mut doc, page, geom) = document("q 100 0 0 100 0 100 cm /Im0 Do Q");
        let stencil = image(&mut doc, dictionary! { "Type" => "XObject", "Subtype" => "Image", "Width" => 8, "Height" => 2, "ImageMask" => true }, vec![0, 0]);
        place(&mut doc, page, &[(b"Im0", stencil)]);
        assert_eq!(apply(&mut doc, page, &geom, &top).unwrap().blocked, 0);
        assert_eq!(samples(&doc, stencil), vec![0xFF, 0x00]);
        // A soft mask shared by two pictures stops the redaction before anything changes.
        let (mut doc, page, geom) = document("q 50 0 0 100 0 100 cm /Im0 Do Q q 50 0 0 100 50 100 cm /Im1 Do Q");
        let shared = image(&mut doc, dictionary! { "Type" => "XObject", "Subtype" => "Image", "Width" => 2, "Height" => 2, "ColorSpace" => "DeviceGray", "BitsPerComponent" => 8 }, vec![10, 20, 30, 40]);
        let first = image(&mut doc, dictionary! { "Type" => "XObject", "Subtype" => "Image", "Width" => 2, "Height" => 2, "ColorSpace" => "DeviceRGB", "BitsPerComponent" => 8, "SMask" => shared }, vec![7; 12]);
        let second = image(&mut doc, dictionary! { "Type" => "XObject", "Subtype" => "Image", "Width" => 2, "Height" => 2, "ColorSpace" => "DeviceRGB", "BitsPerComponent" => 8, "SMask" => shared }, vec![7; 12]);
        place(&mut doc, page, &[(b"Im0", first), (b"Im1", second)]);
        let report = apply(&mut doc, page, &geom, &[Rect { x: 0.0, y: 0.0, w: 49.0, h: 49.0 }]).unwrap();
        assert!(report.blocked > 0, "{report:?}");
        assert_eq!(samples(&doc, first), vec![7; 12]);
        assert_eq!(samples(&doc, shared), vec![10, 20, 30, 40]);
    }

    #[test]
    fn an_image_that_cannot_be_read_stops_the_whole_redaction() {
        let (mut doc, page, geom) = document("BT /F1 12 Tf 20 100 Td (Secret) Tj ET q 100 0 0 100 0 100 cm /Im0 Do Q");
        let coded = image(&mut doc, dictionary! { "Type" => "XObject", "Subtype" => "Image", "Width" => 2, "Height" => 2, "ColorSpace" => "DeviceRGB", "BitsPerComponent" => 8, "Filter" => "JPXDecode" }, vec![0; 3]);
        place(&mut doc, page, &[(b"Im0", coded)]);
        let report = apply(&mut doc, page, &geom, &[Rect { x: 20.0, y: 80.0, w: 80.0, h: 20.0 }]).unwrap();
        assert!(report.blocked > 0 && report.removed_glyphs > 0, "{report:?}");
        assert!(String::from_utf8_lossy(&doc.get_page_content(page)).contains("(Secret)"), "the glyphs stay when the image stops the redaction");
        // Whole-image removal needs no decoding.
        let report = apply(&mut doc, page, &geom, &[Rect { x: -1.0, y: -1.0, w: 102.0, h: 121.0 }]).unwrap();
        assert_eq!((report.blocked, report.removed_images), (0, 1), "{report:?}");
        assert!(!String::from_utf8_lossy(&doc.get_page_content(page)).contains("Secret"));
    }
    #[test]
    fn shared_image_in_reachable_pages_is_never_modified() {
        let (mut doc, first, geom) = document("q 100 0 0 100 0 100 cm /Im0 Do Q");
        let pixels = vec![7; 12];
        let photo = image(&mut doc, dictionary! { "Type" => "XObject", "Subtype" => "Image", "Width" => 2, "Height" => 2, "ColorSpace" => "DeviceRGB", "BitsPerComponent" => 8 }, pixels.clone());
        place(&mut doc, first, &[(b"Im0", photo)]);
        let parent = doc.get_dictionary(first).unwrap().get(b"Parent").unwrap().as_reference().unwrap();
        let second = doc.add_object(doc.get_object(first).unwrap().clone());
        doc.get_dictionary_mut(parent).unwrap().set("Kids", vec![Object::Reference(first), Object::Reference(second)]);
        let catalog = doc.add_object(Object::Dictionary(dictionary! { "Type" => "Catalog", "Pages" => parent }));
        doc.trailer.set("Root", catalog);
        let before = doc.get_page_content(first);
        let report = apply(&mut doc, first, &geom, &[Rect { x: 0.0, y: 0.0, w: 49.0, h: 49.0 }]).unwrap();
        assert!(report.blocked > 0);
        assert_eq!(samples(&doc, photo), pixels);
        assert_eq!(doc.get_page_content(first), before);
        assert_eq!(doc.get_page_content(second), before);
    }

}
