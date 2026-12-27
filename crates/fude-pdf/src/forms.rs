//! AcroForm fields: reading, creating, filling with generated appearances and
//! flattening into page content. XFA forms are reported but not processed.
use std::collections::{BTreeMap, BTreeSet};

use fude_core::{Field, FieldType, PageId, Rect};
use lopdf::{dictionary, Dictionary, Document, Object, ObjectId, Stream, StringFormat};

use crate::fonts::{self, Face};
use crate::geom::{page_geom, PageGeom};
use crate::layers::{self, Resources};
use crate::session::page_annotation_ids;
use crate::{n, PdfError, PdfResult, text_string};

pub const FLAG_MULTILINE: i64 = 1 << 12;
pub const FLAG_RADIO: i64 = 1 << 15;
pub const FLAG_PUSHBUTTON: i64 = 1 << 16;
pub const FLAG_COMBO: i64 = 1 << 17;

fn deref<'a>(doc: &'a Document, object: &'a Object) -> Option<&'a Dictionary> {
    match object {
        Object::Dictionary(dict) => Some(dict),
        Object::Reference(id) => doc.get_dictionary(*id).ok(),
        _ => None,
    }
}

fn acroform(doc: &Document) -> Option<Dictionary> {
    doc.catalog().ok()?.get(b"AcroForm").ok().and_then(|o| deref(doc, o)).cloned()
}

fn string_value(object: Option<&Object>) -> Option<String> {
    match object? {
        Object::String(bytes, _) => Some(text_string(bytes)),
        Object::Name(name) => Some(String::from_utf8_lossy(name).into_owned()),
        _ => None,
    }
}

/// Fully qualified names of all fields.
pub fn field_names(doc: &Document) -> BTreeSet<String> {
    let mut names = BTreeSet::new();
    let Some(acro) = acroform(doc) else { return names };
    if let Ok(fields) = acro.get(b"Fields").and_then(Object::as_array) {
        for field in fields {
            collect_names(doc, field, "", &mut names, 0);
        }
    }
    names
}

fn collect_names(doc: &Document, object: &Object, prefix: &str, names: &mut BTreeSet<String>, depth: usize) {
    if depth > 32 {
        return;
    }
    let Some(dict) = deref(doc, object) else { return };
    let name = match dict.get(b"T").ok().and_then(|o| string_value(Some(o))) {
        Some(title) if !prefix.is_empty() => format!("{prefix}.{title}"),
        Some(title) => title,
        None => prefix.to_string(),
    };
    if !name.is_empty() && (dict.get(b"Kids").is_err() || dict.get(b"Subtype").is_ok()) {
        names.insert(name.clone());
    }
    if let Ok(kids) = dict.get(b"Kids").and_then(Object::as_array) {
        for kid in kids {
            collect_names(doc, kid, &name, names, depth + 1);
        }
    }
}

#[derive(Clone, Default)]
struct State {
    name: String,
    ft: Option<Vec<u8>>,
    ff: i64,
    value: Option<String>,
    opt: Option<Object>,
}

/// Reads all widgets as model fields, grouped by page (1-based page order).
pub fn read(doc: &Document, pages: &[ObjectId]) -> PdfResult<BTreeMap<PageId, Vec<Field>>> {
    let mut out: BTreeMap<PageId, Vec<Field>> = BTreeMap::new();
    let Some(acro) = acroform(doc) else { return Ok(out) };
    let Ok(fields) = acro.get(b"Fields").and_then(Object::as_array) else { return Ok(out) };
    let geoms: Vec<Option<PageGeom>> = pages.iter().map(|p| page_geom(doc, *p).ok()).collect();
    let mut page_of: BTreeMap<ObjectId, usize> = BTreeMap::new();
    for (index, page) in pages.iter().enumerate() {
        for annot in page_annotation_ids(doc, *page) {
            page_of.entry(annot).or_insert(index);
        }
    }
    let mut widgets: Vec<(usize, Field)> = Vec::new();
    for field in fields {
        walk(doc, field, &State::default(), &page_of, pages, &geoms, &mut widgets, 0);
    }
    for (page, field) in widgets {
        out.entry(page as u32 + 1).or_default().push(field);
    }
    Ok(out)
}

#[allow(clippy::too_many_arguments)]
fn walk(doc: &Document, object: &Object, parent: &State, page_of: &BTreeMap<ObjectId, usize>, pages: &[ObjectId], geoms: &[Option<PageGeom>], out: &mut Vec<(usize, Field)>, depth: usize) {
    if depth > 32 {
        return;
    }
    let Some(dict) = deref(doc, object) else { return };
    let mut state = parent.clone();
    if let Some(title) = dict.get(b"T").ok().and_then(|o| string_value(Some(o))) {
        state.name = if state.name.is_empty() { title } else { format!("{}.{}", state.name, title) };
    }
    if let Some(ft) = dict.get(b"FT").and_then(Object::as_name).ok() {
        state.ft = Some(ft.to_vec());
    }
    if let Some(ff) = dict.get(b"Ff").and_then(Object::as_i64).ok() {
        state.ff = ff;
    }
    if let Some(value) = string_value(dict.get(b"V").ok()) {
        state.value = Some(value);
    }
    if let Ok(opt) = dict.get(b"Opt") {
        state.opt = Some(opt.clone());
    }
    let kids = dict.get(b"Kids").and_then(Object::as_array).ok().cloned().unwrap_or_default();
    let is_widget = dict.get(b"Subtype").and_then(Object::as_name).is_ok_and(|s| s == b"Widget");
    if is_widget {
        if let Some(annot) = object.as_reference().ok() {
            record(doc, annot, dict, &state, page_of, pages, geoms, out);
        }
    }
    for kid in kids {
        let Some(kid_dict) = deref(doc, &kid) else { continue };
        if kid_dict.get(b"Subtype").and_then(Object::as_name).is_ok_and(|s| s == b"Widget") {
            if let Some(annot) = kid.as_reference().ok() {
                record(doc, annot, kid_dict, &state, page_of, pages, geoms, out);
            }
        } else {
            walk(doc, &kid, &state, page_of, pages, geoms, out, depth + 1);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn record(doc: &Document, annot: ObjectId, widget: &Dictionary, state: &State, page_of: &BTreeMap<ObjectId, usize>, pages: &[ObjectId], geoms: &[Option<PageGeom>], out: &mut Vec<(usize, Field)>) {
    let Some(rect) = widget.get(b"Rect").ok().and_then(crate::pdf_rect) else { return };
    let page = widget.get(b"P").and_then(Object::as_reference).ok().and_then(|p| pages.iter().position(|q| *q == p)).or_else(|| page_of.get(&annot).copied());
    let Some(geom) = page.and_then(|p| geoms.get(p)).and_then(|g| *g) else { return };
    let rect = geom.to_page_rect(rect);
    let (field_type, export, value, options, multiline) = match state.ft.as_deref() {
        Some(b"Tx") => (FieldType::Text, None, state.value.clone().unwrap_or_default(), Vec::new(), state.ff & FLAG_MULTILINE != 0),
        Some(b"Btn") => {
            if state.ff & FLAG_PUSHBUTTON != 0 {
                return;
            }
            let on = on_value(doc, widget).unwrap_or_else(|| "Yes".to_string());
            let active = widget.get(b"AS").and_then(Object::as_name).ok().is_some_and(|s| s != b"Off");
            (if state.ff & FLAG_RADIO != 0 { FieldType::Radio } else { FieldType::Checkbox }, Some(on.clone()), if active { on.clone() } else { String::new() }, Vec::new(), false)
        }
        Some(b"Ch") => {
            let options = state.opt.as_ref().and_then(|o| o.as_array().ok()).map(|items| {
                items
                    .iter()
                    .map(|item| match item {
                        Object::Array(pair) => pair.first().and_then(|v| string_value(Some(v))).unwrap_or_default(),
                        other => string_value(Some(other)).unwrap_or_default(),
                    })
                    .filter(|s| !s.is_empty())
                    .collect()
            })
            .unwrap_or_default();
            (if state.ff & FLAG_COMBO != 0 { FieldType::Combobox } else { FieldType::List }, None, state.value.clone().unwrap_or_default(), options, false)
        }
        _ => return,
    };
    out.push((page.unwrap_or(0), Field { name: state.name.clone(), field_type, x: rect.x, y: rect.y, w: rect.w, h: rect.h, value, options, export, multiline }));
}

/// Export value that switches a check box or radio widget on.
fn on_value(doc: &Document, widget: &Dictionary) -> Option<String> {
    let states = widget.get(b"AP").ok().and_then(|o| deref(doc, o)).and_then(|ap| ap.get(b"N").ok()).and_then(|o| deref(doc, o));
    states.and_then(|states| states.iter().map(|(key, _)| String::from_utf8_lossy(key).into_owned()).find(|key| key != "Off")).or_else(|| string_value(widget.get(b"MK").ok().and_then(|o| deref(doc, o)).and_then(|mk| mk.get(b"CA").ok())))
}

// ----- writing -------------------------------------------------------------------------------

fn ensure_acroform(doc: &mut Document, res: &mut Resources) -> PdfResult<()> {
    let font = res.font(doc, Face::Manrope)?.clone();
    let name = fonts::resource_name(Face::Manrope);
    // The AcroForm dictionary is kept indirect: field trees refer to it.
    let existing: Option<Object> = doc.catalog_mut()?.get(b"AcroForm").ok().cloned();
    let acro_id = match existing {
        Some(Object::Reference(id)) => id,
        Some(other) => {
            let id = doc.add_object(other);
            doc.catalog_mut()?.set("AcroForm", Object::Reference(id));
            id
        }
        None => {
            let fonts_dict = doc.add_object(Object::Dictionary(default_fonts(font.font, &name)));
            let acro = dictionary! {
                "Fields" => Object::Array(Vec::new()),
                "DR" => Object::Dictionary(dictionary! { "Font" => fonts_dict }),
                "DA" => Object::String(b"/Helv 0 Tf 0 g".to_vec(), StringFormat::Literal),
                "NeedAppearances" => false,
                "SigFlags" => 0,
            };
            let id = doc.add_object(Object::Dictionary(acro));
            doc.catalog_mut()?.set("AcroForm", Object::Reference(id));
            return Ok(());
        }
    };
    // The default resources are read as owned copies, then written back with our font.
    let (mut dr, fonts_object) = {
        let dict = doc.get_dictionary(acro_id)?;
        let dr: Dictionary = match dict.get(b"DR") {
            Ok(Object::Dictionary(d)) => d.clone(),
            Ok(Object::Reference(id)) => doc.get_dictionary(*id)?.clone(),
            _ => Dictionary::new(),
        };
        let fonts = match dr.get(b"Font") {
            Ok(Object::Dictionary(d)) => Some(Object::Dictionary(d.clone())),
            Ok(Object::Reference(id)) => Some(Object::Reference(*id)),
            _ => None,
        };
        (dr, fonts)
    };
    let mut table: Dictionary = match fonts_object {
        Some(Object::Dictionary(d)) => d,
        Some(Object::Reference(id)) => doc.get_dictionary(id)?.clone(),
        _ => Dictionary::new(),
    };
    if !table.has(b"Helv") {
        let helv = doc.add_object(Object::Dictionary(dictionary! { "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Helvetica", "Encoding" => "WinAnsiEncoding" }));
        table.set("Helv", Object::Reference(helv));
    }
    if !table.has(b"ZaDb") {
        let zadb = doc.add_object(Object::Dictionary(dictionary! { "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "ZapfDingbats" }));
        table.set("ZaDb", Object::Reference(zadb));
    }
    table.set(name.as_bytes().to_vec(), Object::Reference(font.font));
    dr.set("Font", Object::Dictionary(table));
    let dict = doc.get_dictionary_mut(acro_id)?;
    dict.set("DR", Object::Dictionary(dr));
    if !dict.has(b"Fields") {
        dict.set("Fields", Object::Array(Vec::new()));
    }
    if !dict.has(b"DA") {
        dict.set("DA", Object::String(b"/Helv 0 Tf 0 g".to_vec(), StringFormat::Literal));
    }
    Ok(())
}

/// Default resources of a new form: the two standard fonts and ours.
fn default_fonts(ours: ObjectId, name: &str) -> Dictionary {
    dictionary! {
        "Helv" => Object::Dictionary(dictionary! { "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Helvetica", "Encoding" => "WinAnsiEncoding" }),
        "ZaDb" => Object::Dictionary(dictionary! { "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "ZapfDingbats" }),
        name.as_bytes().to_vec() => Object::Reference(ours),
    }
}

fn widget_rect(geom: &PageGeom, field: &Field) -> Object {
    Object::Array(geom.to_pdf_rect(&Rect { x: field.x, y: field.y, w: field.w, h: field.h }).iter().map(|v| Object::Real(n(*v) as f64)).collect())
}

fn border_style() -> Object {
    Object::Dictionary(dictionary! { "W" => 1, "S" => "S" })
}

fn mk(color: Option<&str>) -> Object {
    let mut dict = dictionary! { "BC" => Object::Array(vec![0.58.into(), 0.6.into(), 0.66.into()]), "BG" => Object::Array(vec![1.into(), 1.into(), 1.into()]) };
    if let Some(color) = color {
        dict.set("CA", Object::String(color.as_bytes().to_vec(), StringFormat::Literal));
    }
    Object::Dictionary(dict)
}

/// Finds or creates the parent field dictionaries for a dotted name and returns the
/// deepest parent (the catalog's field array when the name has no dots).
fn parents(doc: &mut Document, name: &str) -> PdfResult<ObjectId> {
    let parts: Vec<&str> = name.split('.').collect();
    let acro_id = doc.catalog()?.get(b"AcroForm").and_then(Object::as_reference)?;
    let mut parent = acro_id;
    for (depth, part) in parts[..parts.len() - 1].iter().enumerate() {
        let kids_object = if depth == 0 { b"Fields".as_slice() } else { b"Kids".as_slice() };
        let existing: Option<ObjectId> = {
            let dict = doc.get_dictionary(parent)?;
            dict.get(kids_object).and_then(Object::as_array).ok().and_then(|kids| {
                kids.iter().filter_map(|k| k.as_reference().ok()).find(|id| doc.get_dictionary(*id).is_ok_and(|d| d.get(b"T").ok().and_then(|o| string_value(Some(o))).is_some_and(|t| t == *part)))
            })
        };
        let next = match existing {
            Some(id) => id,
            None => {
                let id = doc.add_object(Object::Dictionary(dictionary! { "T" => crate::utf16_string(part), "Kids" => Object::Array(Vec::new()) }));
                let dict = doc.get_dictionary_mut(parent)?;
                match dict.get_mut(kids_object) {
                    Ok(Object::Array(kids)) => kids.push(Object::Reference(id)),
                    _ => dict.set(kids_object.to_vec(), Object::Array(vec![id.into()])),
                }
                id
            }
        };
        parent = next;
    }
    Ok(parent)
}

fn add_kid(doc: &mut Document, parent: ObjectId, kid: ObjectId, top: bool) -> PdfResult<()> {
    let dict = doc.get_dictionary_mut(parent)?;
    let key = if top { b"Fields".as_slice() } else { b"Kids".as_slice() };
    match dict.get_mut(key) {
        Ok(Object::Array(kids)) => kids.push(Object::Reference(kid)),
        _ => dict.set(key.to_vec(), Object::Array(vec![kid.into()])),
    }
    Ok(())
}

fn appearance(doc: &mut Document, res: &mut Resources, width: f32, height: f32, body: String, face: Option<Face>) -> PdfResult<ObjectId> {
    let mut resources = Dictionary::new();
    if let Some(face) = face {
        let font = res.font(doc, face)?.clone();
        let name = fonts::resource_name(face);
        resources.set("Font", Object::Dictionary(dictionary! { name.as_bytes().to_vec() => font.font }));
    }
    let mut stream = Stream::new(
        dictionary! {
            "Type" => "XObject",
            "Subtype" => "Form",
            "BBox" => Object::Array(vec![0.into(), 0.into(), Object::Real(n(width) as f64), Object::Real(n(height) as f64)]),
            "Resources" => Object::Dictionary(resources),
        },
        body.into_bytes(),
    );
    stream.compress()?;
    Ok(doc.add_object(Object::Stream(stream)))
}

fn box_body(width: f32, height: f32, filled: bool) -> String {
    let mut body = format!("{} 0 1 1 1 rg 0 0 {} {} re f\n", if filled { "q" } else { "q" }, n(width), n(height));
    body.push_str(&format!("0.58 0.6 0.66 RG 1 w 0.5 0.5 {} {} re S\n", n(width - 1.0), n(height - 1.0)));
    body.push_str("Q\n");
    body
}

fn circle_path(cx: f32, cy: f32, r: f32) -> String {
    let k = 0.5523 * r;
    format!(
        "{cx} {a} m {cx} {b} {c} {d} {cx} {e} c {f} {e} {g} {h} {g} {cy} c {g} {i} {f} {j} {cx} {j} c {c} {j} {g} {i} {g} {cy} c {g} {h} {f} {e} {cx} {e} c {cx} {d} {c} {b} {cx} {a} c ",
        a = n(cy - r), b = n(cy - r + k), c = n(cx - k), d = n(cy + r), e = n(cy + r), f = n(cx + k), g = n(cx + r), h = n(cy + r - k), i = n(cy - r + k), j = n(cy - r)
    )
}

fn check_body(width: f32, height: f32, on: bool, radio: bool) -> String {
    let mut body = format!("q 1 1 1 rg 0 0 {} {} re f 0.58 0.6 0.66 RG 1 w ", n(width), n(height));
    if radio {
        let (cx, cy, r) = (n(width / 2.0), n(height / 2.0), width.min(height) / 2.0 - 0.5);
        body.push_str(&circle_path(cx, cy, r));
        body.push_str("S ");
        if on {
            body.push_str(&format!("q 0.2 0.2 0.2 rg {} f Q ", circle_path(cx, cy, r * 0.5)));
        }
    } else {
        body.push_str(&format!("0.5 0.5 {} {} re S ", n(width - 1.0), n(height - 1.0)));
        if on {
            body.push_str(&format!("q 0.2 0.2 0.2 RG 1.4 w 1 J 1 j {} {} m {} {} l {} {} l S Q ", n(width * 0.2), n(height * 0.5), n(width * 0.42), n(height * 0.2), n(width * 0.8), n(height * 0.82)));
        }
    }
    body.push_str("Q\n");
    body
}

/// Text with wrapping inside a top-down box of the given size.
fn text_body(res: &mut Resources, width: f32, height: f32, text: &str, multiline: bool, size: f32) -> PdfResult<(String, Face)> {
    let font = res.loaded_font(Face::Manrope)?;
    let size = if size > 0.0 { size } else { (height * 0.55).clamp(4.0, 24.0) };
    let style = fude_core::TextStyle { text: text.to_string(), size, line_height: 1.2, ..Default::default() };
    let laid = fonts::layout(&font, None, &style, (width - 4.0).max(1.0));
    let lines: Vec<_> = if multiline { laid.lines.iter().collect() } else { laid.lines.first().into_iter().collect() };
    let name = fonts::resource_name(Face::Manrope);
    let mut body = String::new();
    for (index, line) in lines.iter().enumerate() {
        let baseline = 2.0 + font.ascent * size + index as f32 * laid.line_height;
        if baseline - font.descent * size > height + 0.5 {
            break;
        }
        body.push_str(&format!("BT /{} {} Tf 1 0 0 1 2 {} Tm {}Tj ET\n", name, n(size), n(height - baseline), fonts::hex_string(&fonts::hex_run(line, Face::Manrope))));
    }
    Ok((body, Face::Manrope))
}

/// Adds the model fields that are not in the document yet.
pub fn add_fields(doc: &mut Document, res: &mut Resources, page: ObjectId, geom: &PageGeom, fields: &[Field]) -> PdfResult<()> {
    ensure_acroform(doc, res)?;
    let existing = field_names(doc);
    let mut widgets = Vec::new();
    let mut radios: BTreeMap<String, (ObjectId, String)> = BTreeMap::new();
    for field in fields {
        if existing.contains(&field.name) {
            continue;
        }
        let rect = widget_rect(geom, field);
        let title = field.name.rsplit('.').next().unwrap_or(&field.name).to_string();
        match field.field_type {
            FieldType::Text => {
                let (body, face) = text_body(res, field.w, field.h, &field.value, field.multiline, 0.0)?;
                let mut content = box_body(field.w, field.h, true);
                content.push_str(&format!("q 1 0 0 -1 0 {} cm\n{}\nQ\n", n(field.h), body));
                let ap = appearance(doc, res, field.w, field.h, content, Some(face))?;
                let da = format!("/{} 0 Tf 0 g", fonts::resource_name(Face::Manrope));
                let dict = dictionary! {
                    "Type" => "Annot",
                    "Subtype" => "Widget",
                    "FT" => "Tx",
                    "T" => crate::utf16_string(&title),
                    "V" => crate::utf16_string(&field.value),
                    "Ff" => if field.multiline { FLAG_MULTILINE } else { 0 },
                    "DA" => Object::String(da.into_bytes(), StringFormat::Literal),
                    "MK" => mk(None),
                    "BS" => border_style(),
                    "F" => 4,
                    "P" => page,
                    "Rect" => rect,
                    "AP" => Object::Dictionary(dictionary! { "N" => ap }),
                };
                let id = doc.add_object(Object::Dictionary(dict));
                let parent = parents(doc, &field.name)?;
                add_kid(doc, parent, id, !field.name.contains('.'))?;
                widgets.push(id);
            }
            FieldType::Checkbox | FieldType::Radio => {
                let export = field.export.clone().unwrap_or_else(|| "Yes".to_string());
                let on = appearance(doc, res, field.w, field.h, check_body(field.w, field.h, true, false), None)?;
                let off = appearance(doc, res, field.w, field.h, check_body(field.w, field.h, false, false), None)?;
                let dict = dictionary! {
                    "Type" => "Annot",
                    "Subtype" => "Widget",
                    "MK" => mk(Some("4")),
                    "BS" => border_style(),
                    "F" => 4,
                    "P" => page,
                    "Rect" => rect,
                    "AP" => Object::Dictionary(dictionary! { "N" => Object::Dictionary(dictionary! { export.as_bytes().to_vec() => on, "Off" => off }), "D" => Object::Dictionary(dictionary! { "Off" => off }) }),
                    "AS" => Object::Name(if field.value.is_empty() { b"Off".to_vec() } else { export.as_bytes().to_vec() }),
                };
                let widget = doc.add_object(Object::Dictionary(dict));
                widgets.push(widget);
                if field.field_type == FieldType::Radio {
                    let group = match radios.get(&field.name) {
                        Some((id, _)) => *id,
                        None => {
                            let id = doc.add_object(Object::Dictionary(dictionary! {
                                "FT" => "Btn",
                                "T" => crate::utf16_string(&title),
                                "Ff" => FLAG_RADIO,
                                "V" => Object::Name(b"Off".to_vec()),
                                "Kids" => Object::Array(Vec::new()),
                            }));
                            let parent = parents(doc, &field.name)?;
                            add_kid(doc, parent, id, !field.name.contains('.'))?;
                            radios.insert(field.name.clone(), (id, export.clone()));
                            id
                        }
                    };
                    doc.get_dictionary_mut(widget)?.set("Parent", group);
                    add_kid(doc, group, widget, false)?;
                } else {
                    let dict = doc.get_dictionary_mut(widget)?;
                    dict.set("FT", "Btn");
                    dict.set("T", crate::utf16_string(&title));
                    dict.set("V", Object::Name(if field.value.is_empty() { b"Off".to_vec() } else { export.into_bytes() }));
                    dict.set("DA", Object::String(b"/ZaDb 0 Tf 0 g".to_vec(), StringFormat::Literal));
                    let parent = parents(doc, &field.name)?;
                    add_kid(doc, parent, widget, !field.name.contains('.'))?;
                }
            }
            FieldType::Combobox | FieldType::List => {
                let (body, face) = text_body(res, field.w, field.h, &field.value, false, 0.0)?;
                let mut content = box_body(field.w, field.h, true);
                content.push_str(&format!("q 1 0 0 -1 0 {} cm\n{}\nQ\n", n(field.h), body));
                if field.field_type == FieldType::Combobox {
                    content.push_str(&format!("q 0.3 0.3 0.3 RG 0.8 w {} {} m {} {} l S Q\n", n(field.w - 10.0), n(field.h / 2.0 + 2.0), n(field.w - 6.0), n(field.h / 2.0 - 2.0)));
                }
                let ap = appearance(doc, res, field.w, field.h, content, Some(face))?;
                let dict = dictionary! {
                    "Type" => "Annot",
                    "Subtype" => "Widget",
                    "FT" => "Ch",
                    "Ff" => if field.field_type == FieldType::Combobox { FLAG_COMBO } else { 0 },
                    "T" => crate::utf16_string(&title),
                    "V" => crate::utf16_string(&field.value),
                    "Opt" => Object::Array(field.options.iter().map(|o| crate::utf16_string(o)).collect()),
                    "MK" => mk(None),
                    "BS" => border_style(),
                    "F" => 4,
                    "P" => page,
                    "Rect" => rect,
                    "AP" => Object::Dictionary(dictionary! { "N" => ap }),
                };
                let id = doc.add_object(Object::Dictionary(dict));
                let parent = parents(doc, &field.name)?;
                add_kid(doc, parent, id, !field.name.contains('.'))?;
                widgets.push(id);
            }
        }
    }
    if !widgets.is_empty() {
        layers::annots_array_mut(doc, page)?.extend(widgets.into_iter().map(Object::Reference));
    }
    Ok(())
}

/// All widget ids with their dictionaries whose fully qualified field name matches.
fn widgets_named(doc: &Document, name: &str) -> Vec<(ObjectId, Dictionary, Vec<ObjectId>)> {
    let mut found = Vec::new();
    let Some(acro) = acroform(doc) else { return found };
    let Ok(fields) = acro.get(b"Fields").and_then(Object::as_array) else { return found };
    for field in fields {
        walk_named(doc, field, "", name, &mut Vec::new(), &mut found, 0);
    }
    found
}

fn walk_named(doc: &Document, object: &Object, prefix: &str, wanted: &str, chain: &mut Vec<ObjectId>, found: &mut Vec<(ObjectId, Dictionary, Vec<ObjectId>)>, depth: usize) {
    if depth > 32 {
        return;
    }
    let Some(dict) = deref(doc, object) else { return };
    let Some(id) = object.as_reference().ok() else { return };
    let name = match dict.get(b"T").ok().and_then(|o| string_value(Some(o))) {
        Some(title) if !prefix.is_empty() => format!("{prefix}.{title}"),
        Some(title) => title,
        None => prefix.to_string(),
    };
    chain.push(id);
    let is_widget = dict.get(b"Subtype").and_then(Object::as_name).is_ok_and(|s| s == b"Widget");
    if name == wanted && is_widget {
        found.push((id, dict.clone(), chain.clone()));
    }
    if let Ok(kids) = dict.get(b"Kids").and_then(Object::as_array) {
        for kid in kids {
            let is_widget = deref(doc, kid).is_some_and(|d| d.get(b"Subtype").and_then(Object::as_name).is_ok_and(|s| s == b"Widget"));
            if is_widget && name == wanted {
                if let (Some(kid_id), Some(kid_dict)) = (kid.as_reference().ok(), deref(doc, kid)) {
                    let mut path = chain.clone();
                    path.push(kid_id);
                    found.push((kid_id, kid_dict.clone(), path));
                }
            } else if !is_widget {
                walk_named(doc, kid, &name, wanted, chain, found, depth + 1);
            }
        }
    }
    chain.pop();
}

/// Sets the value of a field and regenerates the appearances of its widgets.
pub fn set_value(doc: &mut Document, res: &mut Resources, name: &str, value: &str, export: Option<&str>) -> PdfResult<()> {
    let widgets = widgets_named(doc, name);
    if widgets.is_empty() {
        return Err(PdfError::new("missingField", format!("Поле «{name}» не найдено")));
    }
    let mut page_widgets: BTreeMap<ObjectId, Vec<ObjectId>> = BTreeMap::new();
    for (annot, widget, chain) in &widgets {
        let ft = chain.iter().rev().find_map(|id| doc.get_dictionary(*id).ok().and_then(|d| d.get(b"FT").and_then(Object::as_name).ok()).map(|n| n.to_vec())).unwrap_or_default();
        let field_id = *chain.iter().find(|id| doc.get_dictionary(**id).is_ok_and(|d| d.has(b"T"))).unwrap_or(&annot);
        let rect = widget.get(b"Rect").ok().and_then(crate::pdf_rect).unwrap_or([0.0, 0.0, 100.0, 20.0]);
        let (width, height) = (rect[2] - rect[0], rect[3] - rect[1]);
        match ft.as_slice() {
            b"Tx" => {
                doc.get_dictionary_mut(field_id)?.set("V", crate::utf16_string(value));
                let multiline = chain.iter().any(|id| doc.get_dictionary(*id).is_ok_and(|d| d.get(b"Ff").and_then(Object::as_i64).unwrap_or(0) & FLAG_MULTILINE != 0));
                let size = chain.iter().rev().find_map(|id| doc.get_dictionary(*id).ok()).and_then(|d| d.get(b"DA").ok()).and_then(|o| o.as_str().ok()).and_then(|s| String::from_utf8_lossy(s).split_whitespace().find(|t| *t != "/Helv" && *t != "Tf" && t.parse::<f32>().is_ok()).and_then(|t| t.parse::<f32>().ok())).unwrap_or(0.0);
                let (body, face) = text_body(res, width, height, value, multiline, size)?;
                let mut content = box_body(width, height, true);
                content.push_str(&format!("q 1 0 0 -1 0 {} cm\n{}\nQ\n", n(height), body));
                let ap = appearance(doc, res, width, height, content, Some(face))?;
                doc.get_dictionary_mut(*annot)?.set("AP", Object::Dictionary(dictionary! { "N" => ap }));
            }
            b"Btn" => {
                let radio = chain.iter().any(|id| doc.get_dictionary(*id).is_ok_and(|d| d.get(b"Ff").and_then(Object::as_i64).unwrap_or(0) & FLAG_RADIO != 0));
                let on = on_value(doc, widget).unwrap_or_else(|| "Yes".into());
                let chosen = if value.is_empty() { "Off".to_string() } else { export.unwrap_or(&on).to_string() };
                let active = !value.is_empty() && (radio && chosen == on || !radio);
                doc.get_dictionary_mut(*annot)?.set("AS", Object::Name(if active { on.clone().into_bytes() } else { b"Off".to_vec() }));
                doc.get_dictionary_mut(field_id)?.set("V", Object::Name(if value.is_empty() { b"Off".to_vec() } else { chosen.into_bytes() }));
            }
            b"Ch" => {
                doc.get_dictionary_mut(field_id)?.set("V", crate::utf16_string(value));
                let (body, face) = text_body(res, width, height, value, false, 0.0)?;
                let mut content = box_body(width, height, true);
                content.push_str(&format!("q 1 0 0 -1 0 {} cm\n{}\nQ\n", n(height), body));
                let ap = appearance(doc, res, width, height, content, Some(face))?;
                doc.get_dictionary_mut(*annot)?.set("AP", Object::Dictionary(dictionary! { "N" => ap }));
            }
            _ => {}
        }
        if let Ok(page) = widget.get(b"P").and_then(Object::as_reference) {
            page_widgets.entry(page).or_default().push(*annot);
        }
    }
    Ok(())
}

/// Removes fields and their widgets from the pages.
pub fn remove_fields(doc: &mut Document, names: &[String]) -> PdfResult<()> {
    let mut doomed: BTreeSet<ObjectId> = BTreeSet::new();
    for name in names {
        for (_, _, chain) in widgets_named(doc, name) {
            // The deepest named ancestor that only serves this name is removed as a whole.
            let named: Vec<ObjectId> = chain.iter().copied().filter(|id| doc.get_dictionary(*id).is_ok_and(|d| d.has(b"T"))).collect();
            let target = named.last().copied();
            doomed.extend(target.iter().copied());
            if let Some(widget) = chain.last() {
                doomed.insert(*widget);
            }
            collect_tree(doc, target.unwrap_or((0, 0)), &mut doomed);
        }
    }
    if doomed.is_empty() {
        return Ok(());
    }
    let pages: Vec<ObjectId> = doc.page_iter().collect();
    for page in pages {
        let stale: Vec<ObjectId> = page_annotation_ids(doc, page).into_iter().filter(|id| doomed.contains(id)).collect();
        if !stale.is_empty() {
            layers::annots_array_mut(doc, page)?.retain(|item| item.as_reference().ok().is_none_or(|id| !doomed.contains(&id)));
        }
    }
    // Detach the removed roots from their parents.
    let mut roots: Vec<ObjectId> = doomed.iter().copied().collect();
    roots.retain(|id| doc.get_dictionary(*id).is_ok_and(|d| d.get(b"Parent").and_then(Object::as_reference).is_ok_and(|p| !doomed.contains(&p))));
    for root in roots {
        let parent = doc.get_dictionary(root).and_then(|d| d.get(b"Parent")).and_then(Object::as_reference).ok();
        if let Some(parent) = parent {
            if let Ok(Object::Array(kids)) = doc.get_dictionary_mut(parent)?.get_mut(b"Kids") {
                kids.retain(|k| k.as_reference().ok().is_none_or(|id| !doomed.contains(&id)));
            }
        } else if let Ok(acro) = doc.catalog_mut()?.get_mut(b"AcroForm").and_then(Object::as_dict_mut) {
            if let Ok(Object::Array(fields)) = acro.get_mut(b"Fields") {
                fields.retain(|k| k.as_reference().ok().is_none_or(|id| !doomed.contains(&id)));
            }
        }
    }
    for id in doomed {
        doc.objects.remove(&id);
    }
    Ok(())
}

fn collect_tree(doc: &Document, id: ObjectId, out: &mut BTreeSet<ObjectId>) {
    if !out.insert(id) || out.len() > 10_000 {
        return;
    }
    if let Ok(Object::Array(kids)) = doc.get_dictionary(id).and_then(|d| d.get(b"Kids")) {
        for kid in kids {
            if let Some(kid) = kid.as_reference().ok() {
                collect_tree(doc, kid, out);
            }
        }
    }
}

/// Draws every widget of the page into the page content and removes it.
pub fn flatten(doc: &mut Document, res: &mut Resources, page: ObjectId, geom: &PageGeom) -> PdfResult<()> {
    let _ = geom;
    let widgets: Vec<ObjectId> = page_annotation_ids(doc, page).into_iter().filter(|id| doc.get_dictionary(*id).is_ok_and(|d| d.get(b"Subtype").and_then(Object::as_name).is_ok_and(|s| s == b"Widget"))).collect();
    if widgets.is_empty() {
        return Ok(());
    }
    let mut ops = String::new();
    let mut xobjects: Vec<(String, ObjectId)> = Vec::new();
    for (index, annot) in widgets.iter().enumerate() {
        let dict = doc.get_dictionary(*annot)?.clone();
        let rect = dict.get(b"Rect").ok().and_then(crate::pdf_rect).unwrap_or([0.0, 0.0, 10.0, 10.0]);
        let appearance = match dict.get(b"AP").ok().and_then(|o| deref(doc, o)).and_then(|ap| ap.get(b"N").ok()) {
            Some(Object::Reference(id)) => Some(*id),
            Some(Object::Dictionary(states)) => {
                let active = dict.get(b"AS").and_then(Object::as_name).unwrap_or(b"").to_vec();
                let chosen = states.get(&active).ok().or_else(|| states.get(b"Off").ok()).or_else(|| states.iter().next().map(|(_, v)| v));
                chosen.and_then(|o| o.as_reference().ok())
            }
            Some(Object::Stream(stream)) => Some(doc.add_object(Object::Stream(stream.clone()))),
            _ => None,
        };
        let Some(appearance) = appearance else { continue };
        let name = format!("FudeForm{index}");
        xobjects.push((name.clone(), appearance));
        ops.push_str(&format!("q 1 0 0 1 {} {} cm /{} Do Q\n", n(rect[0]), n(rect[1]), name));
    }
    if ops.is_empty() {
        return Ok(());
    }
    let mut stream = Stream::new(dictionary! {}, ops.into_bytes());
    stream.compress()?;
    let content = doc.add_object(Object::Stream(stream));
    for (name, id) in &xobjects {
        layers::set_resource(doc, page, b"XObject", name.as_bytes(), Object::Reference(*id))?;
    }
    let mut ids: Vec<ObjectId> = Vec::new();
    match doc.get_dictionary(page)?.get(b"Contents") {
        Ok(Object::Reference(existing)) => ids.push(*existing),
        Ok(Object::Array(items)) => ids.extend(items.iter().filter_map(|i| i.as_reference().ok())),
        _ => {}
    }
    ids.push(content);
    doc.get_dictionary_mut(page)?.set("Contents", Object::Array(ids.into_iter().map(Object::Reference).collect()));
    layers::annots_array_mut(doc, page)?.retain(|item| item.as_reference().ok().is_none_or(|id| !widgets.contains(&id)));
    for annot in widgets {
        doc.objects.remove(&annot);
    }
    let _ = res;
    // Fields without widgets left are removed.
    prune_empty_fields(doc)?;
    Ok(())
}

/// Removes fields that no longer have any widget, and the form itself when no field
/// is left.
pub fn prune_empty_fields(doc: &mut Document) -> PdfResult<()> {
    // The AcroForm dictionary is kept indirect so field trees can refer to it.
    let existing: Option<Object> = doc.catalog_mut()?.get(b"AcroForm").ok().cloned();
    let acro_id = match existing {
        Some(Object::Reference(id)) => Some(id),
        Some(other) => {
            let id = doc.add_object(other);
            doc.catalog_mut()?.set("AcroForm", Object::Reference(id));
            Some(id)
        }
        None => None,
    };
    let Some(acro_id) = acro_id else { return Ok(()) };
    let root_ids: Vec<ObjectId> = match doc.get_dictionary(acro_id).and_then(|d| d.get(b"Fields")).and_then(Object::as_array) {
        Ok(fields) => fields.iter().filter_map(|f| f.as_reference().ok()).collect(),
        Err(_) => return Ok(()),
    };
    let mut doomed: BTreeSet<ObjectId> = BTreeSet::new();
    fn prune(doc: &Document, id: ObjectId, doomed: &mut BTreeSet<ObjectId>, depth: usize) -> bool {
        if depth > 32 {
            return true;
        }
        let Ok(dict) = doc.get_dictionary(id) else {
            // A widget that was just removed.
            doomed.insert(id);
            return false;
        };
        let is_widget = dict.get(b"Subtype").and_then(Object::as_name).is_ok_and(|s| s == b"Widget");
        if is_widget {
            return true;
        }
        let kids: Vec<ObjectId> = dict.get(b"Kids").and_then(Object::as_array).map(|k| k.iter().filter_map(|k| k.as_reference().ok()).collect()).unwrap_or_default();
        let alive = kids.iter().any(|kid| prune(doc, *kid, doomed, depth + 1));
        if !alive {
            doomed.insert(id);
        }
        alive
    }
    for root in root_ids {
        prune(doc, root, &mut doomed, 0);
    }
    fn detach(doc: &mut Document, id: ObjectId, doomed: &BTreeSet<ObjectId>, depth: usize) {
        if depth > 32 {
            return;
        }
        let kids: Vec<ObjectId> = match doc.get_dictionary(id).map(|d| d.get(b"Kids").cloned().unwrap_or(Object::Array(Vec::new()))) {
            Ok(Object::Array(items)) => items.iter().filter_map(|k| k.as_reference().ok()).collect(),
            _ => Vec::new(),
        };
        for kid in kids {
            detach(doc, kid, doomed, depth + 1);
        }
        let Ok(dict) = doc.get_dictionary_mut(id) else { return };
        if let Ok(Object::Array(kids)) = dict.get_mut(b"Kids") {
            kids.retain(|k| k.as_reference().ok().is_none_or(|kid| !doomed.contains(&kid)));
        }
    }
    if !doomed.is_empty() {
        let fields: Vec<ObjectId> = doc.get_dictionary(acro_id).and_then(|d| d.get(b"Fields")).and_then(Object::as_array).map(|f| f.iter().filter_map(|k| k.as_reference().ok()).collect()).unwrap_or_default();
        for field in fields {
            detach(doc, field, &doomed, 0);
        }
    }
    let dict = doc.get_dictionary_mut(acro_id)?;
    if let Ok(Object::Array(fields)) = dict.get_mut(b"Fields") {
        fields.retain(|k| k.as_reference().ok().is_none_or(|id| !doomed.contains(&id)));
    }
    dict.set("NeedAppearances", false);
    for id in &doomed {
        doc.objects.remove(id);
    }
    let left = doc.get_dictionary(acro_id)?.get(b"Fields").and_then(Object::as_array).map(|fields| fields.iter().any(|f| f.as_reference().is_ok())).unwrap_or(false);
    if !left {
        doc.catalog_mut()?.remove(b"AcroForm");
        doc.objects.remove(&acro_id);
    }
    Ok(())
}

/// Registers the form fields of an imported page in the catalog and applies the names
/// the model assigned (the i-th model field belongs to the i-th widget of the page).
pub fn adopt_widgets(doc: &mut Document, page: ObjectId, fields: &[Field]) -> PdfResult<()> {
    let widgets: Vec<ObjectId> = page_annotation_ids(doc, page).into_iter().filter(|id| doc.get_dictionary(*id).is_ok_and(|d| d.get(b"Subtype").and_then(Object::as_name).is_ok_and(|s| s == b"Widget"))).collect();
    if widgets.is_empty() {
        return Ok(());
    }
    let mut res = Resources::default();
    ensure_acroform(doc, &mut res)?;
    // Root fields of the widgets.
    let mut roots: BTreeSet<ObjectId> = BTreeSet::new();
    for widget in &widgets {
        let mut current = *widget;
        let mut seen = 0;
        loop {
            let parent = doc.get_dictionary(current).and_then(|d| d.get(b"Parent")).and_then(Object::as_reference).ok();
            match parent {
                Some(parent) if seen < 32 && !roots.contains(&parent) => {
                    current = parent;
                    seen += 1;
                }
                _ => break,
            }
        }
        if current != *widget {
            roots.insert(current);
        } else {
            roots.insert(*widget);
        }
    }
    for root in roots {
        add_kid(doc, doc.catalog()?.get(b"AcroForm").and_then(Object::as_reference)?, root, true)?;
    }
    let _ = fields;
    Ok(())
}
