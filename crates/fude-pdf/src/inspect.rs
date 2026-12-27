//! Reading a document: metadata, protection flags, bookmarks and annotations.
use lopdf::{Dictionary, Document, Object, ObjectId};

use fude_core::{Kind, LinkTarget, Metadata, Overlay, ShapeStyle};

use crate::{geom::PageGeom, hex_color, number, pdf_rect, text_string};

/// Protection and structure facts the interface must tell the user about.
#[derive(Clone, Debug, Default, PartialEq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Flags {
    pub encrypted: bool,
    /// The file asked for a password before it could be opened.
    pub opened_with_password: bool,
    pub print_allowed: bool,
    pub copy_allowed: bool,
    pub modify_allowed: bool,
    pub annotate_allowed: bool,
    /// The document carries a cryptographic signature that any edit invalidates.
    pub signed: bool,
    pub xfa: bool,
    pub has_forms: bool,
    pub form_fields: usize,
    pub pages: usize,
    pub pdf_version: String,
}

pub fn flags(doc: &Document, pages: usize, opened_with_password: bool) -> Flags {
    let permissions = doc.encryption_state.as_ref().map(|s| s.permissions());
    let allowed = |bit: lopdf::Permissions| permissions.map(|p| p.contains(bit)).unwrap_or(true);
    let acroform = doc.catalog().ok().and_then(|c| c.get(b"AcroForm").ok()).and_then(|o| o.as_dict().ok()).cloned();
    let fields = acroform.as_ref().and_then(|a| a.get(b"Fields").ok()).and_then(|o| o.as_array().ok()).map(|v| v.len()).unwrap_or(0);
    Flags {
        encrypted: doc.was_encrypted(),
        opened_with_password,
        print_allowed: allowed(lopdf::Permissions::PRINTABLE),
        copy_allowed: allowed(lopdf::Permissions::COPYABLE),
        modify_allowed: allowed(lopdf::Permissions::MODIFIABLE),
        annotate_allowed: allowed(lopdf::Permissions::ANNOTABLE),
        signed: acroform.as_ref().map(|a| a.get(b"SigFlags").and_then(Object::as_i64).unwrap_or(0) & 1 == 1 || has_signature_field(doc, a)).unwrap_or(false),
        xfa: acroform.as_ref().map(|a| a.has(b"XFA")).unwrap_or(false),
        has_forms: fields > 0,
        form_fields: fields,
        pages,
        pdf_version: doc.version.clone(),
    }
}

fn has_signature_field(doc: &Document, acroform: &Dictionary) -> bool {
    fn visit(doc: &Document, field: &Object, depth: usize) -> bool {
        if depth > 32 {
            return false;
        }
        let dict = match field {
            Object::Dictionary(dict) => Some(dict),
            Object::Reference(id) => doc.get_dictionary(*id).ok(),
            _ => None,
        };
        let Some(dict) = dict else { return false };
        if dict.get(b"FT").and_then(Object::as_name).is_ok_and(|ft| ft == b"Sig") {
            return true;
        }
        if let Ok(kids) = dict.get(b"Kids").and_then(Object::as_array) {
            return kids.iter().any(|kid| visit(doc, kid, depth + 1));
        }
        false
    }
    acroform.get(b"Fields").and_then(Object::as_array).map(|fields| fields.iter().any(|f| visit(doc, f, 0))).unwrap_or(false)
}

fn info_string(info: &Dictionary, key: &[u8]) -> Option<String> {
    match info.get(key) {
        Ok(Object::String(bytes, _)) => Some(text_string(bytes)).map(|s| s.trim().to_string()).filter(|s| !s.is_empty()),
        _ => None,
    }
}

/// `D:20240102123456+03'00'` → `2024-01-02T12:34:56+03:00`.
pub fn pdf_date_to_iso(raw: &str) -> Option<String> {
    let digits: Vec<char> = raw.trim_start_matches('D').trim_start_matches(':').chars().take(14).collect();
    if digits.len() < 4 || !digits.iter().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let d = |i: usize, count: usize| -> u32 { digits.get(i..i + count).map(|s| s.iter().collect::<String>().parse().unwrap_or(0)).unwrap_or(0) };
    let pad = |v: u32, w: usize| format!("{v:0w$}");
    let mut iso = format!("{}-{}-{}", pad(d(0, 4), 4), pad(d(4, 2), 2), pad(d(6, 2), 2));
    if digits.len() >= 10 {
        iso.push_str(&format!("T{}:{}:{}", pad(d(8, 2), 2), pad(d(10, 2), 2), pad(d(12, 2), 2)));
    }
    let zone = raw.chars().skip_while(|c| c.is_ascii_digit() || *c == 'D' || *c == ':').take(14).collect::<String>();
    if let Some(sign) = zone.find(['+', '-', 'Z']) {
        let sign = zone.as_bytes()[sign];
        if sign == b'Z' {
            iso.push('Z');
        } else {
            let rest: String = zone[zone.find(sign as char).unwrap() + 1..].chars().filter(|c| c.is_ascii_digit()).take(4).collect();
            if rest.len() >= 2 {
                iso.push(sign as char);
                iso.push_str(&rest[..2]);
                if rest.len() >= 4 {
                    iso.push(':');
                    iso.push_str(&rest[2..4]);
                }
            }
        }
    }
    Some(iso)
}

/// ISO date or `D:` date → PDF date string.
pub fn iso_to_pdf_date(iso: &str) -> Option<String> {
    if iso.starts_with('D') {
        return Some(iso.to_string());
    }
    // The zone starts at `+`, at `Z`, or at a `-` after the date (`2024-01-02-03:00`).
    let zone_start = iso.char_indices().find(|(index, c)| *c == '+' || *c == 'Z' || (*c == '-' && *index > 8)).map(|(index, _)| index);
    let (local, zone) = match zone_start {
        Some(index) => (&iso[..index], Some(&iso[index..])),
        None => (iso, None),
    };
    let digits: String = local.chars().filter(|c| c.is_ascii_digit()).collect();
    if digits.len() < 4 {
        return None;
    }
    let mut out = format!("D:{}", &digits[..digits.len().min(14)]);
    if let Some(zone) = zone {
        if zone.starts_with('Z') {
            out.push('Z');
        } else {
            let offset: String = zone[1..].chars().filter(|c| c.is_ascii_digit()).take(4).collect();
            out.push_str(&zone[..1]);
            out.push_str(&offset[..offset.len().min(2)]);
            out.push('\'');
            if offset.len() >= 3 {
                out.push_str(&offset[2..offset.len().min(4)]);
            }
            out.push('\'');
        }
    }
    Some(out)
}

fn xmp_value(xmp: &str, tag: &str) -> Option<String> {
    let start = xmp.find(&format!("<{tag}"))?;
    let end = xmp[start..].find(&format!("</{tag}>"))? + start;
    let inner = &xmp[start..end];
    let body = inner.split_once('>')?.1;
    let item = body.rsplit("<rdf:li").next().unwrap_or(body);
    let value = item.split_once('>').map(|(_, rest)| rest).unwrap_or(item);
    let value = value.split("</rdf:li>").next().unwrap_or(value);
    let decoded = value.replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&#39;", "'").replace("&amp;", "&").trim().to_string();
    (!decoded.is_empty()).then_some(decoded)
}

/// Title, author, subject and keywords from `/Info`, falling back to XMP metadata.
pub fn metadata(doc: &Document) -> Metadata {
    let info = doc.trailer.get(b"Info").and_then(Object::as_reference).ok().and_then(|id| doc.get_dictionary(id).ok()).cloned();
    let xmp = doc.catalog().ok().and_then(|c| c.get(b"Metadata").ok()).and_then(|o| o.as_reference().ok()).and_then(|id| doc.get_object(id).ok()).and_then(|o| o.as_stream().ok()).and_then(|s| s.decompressed_content().ok()).and_then(|b| String::from_utf8(b).ok());
    let from_info = |key: &str| info.as_ref().and_then(|i| info_string(i, key.as_bytes()));
    let from_xmp = |tag: &str| xmp.as_deref().and_then(|x| xmp_value(x, tag));
    let date = |key: &str, tag: &str| from_info(key).or_else(|| from_xmp(tag)).and_then(|d| pdf_date_to_iso(&d));
    Metadata {
        title: from_info("Title").or_else(|| from_xmp("dc:title")),
        author: from_info("Author").or_else(|| from_xmp("dc:creator")),
        subject: from_info("Subject").or_else(|| from_xmp("dc:description")),
        keywords: from_info("Keywords").or_else(|| from_xmp("pdf:Keywords")),
        created: date("CreationDate", "xmp:CreateDate"),
        modified: date("ModDate", "xmp:ModifyDate"),
    }
}

/// Builds a new `/Info` dictionary body from the model.
pub fn info_dictionary(meta: &Metadata, creator: Option<&str>, now: Option<&str>) -> Dictionary {
    let mut dict = Dictionary::new();
    let mut set = |key: &[u8], value: Option<String>| {
        if let Some(value) = value.filter(|v| !v.is_empty()) {
            dict.set(key.to_vec(), Object::String(lopdf::encode_utf8(&value), lopdf::StringFormat::Literal));
        }
    };
    set(b"Title", meta.title.clone());
    set(b"Author", meta.author.clone());
    set(b"Subject", meta.subject.clone());
    set(b"Keywords", meta.keywords.clone());
    set(b"Creator", Some(creator.unwrap_or("Fude PDF").to_string()));
    set(b"Producer", Some("Fude PDF".to_string()));
    for (key, value) in [(b"CreationDate".as_slice(), meta.created.as_deref()), (b"ModDate".as_slice(), now.or(meta.modified.as_deref()))] {
        if let Some(date) = value.and_then(iso_to_pdf_date) {
            dict.set(key.to_vec(), Object::String(date.into_bytes(), lopdf::StringFormat::Literal));
        }
    }
    dict
}

/// Minimal XMP matching the Info dictionary, so both descriptions agree.
pub fn xmp_packet(title: Option<&str>, author: Option<&str>, subject: Option<&str>, keywords: Option<&str>) -> Vec<u8> {
    let escape = |s: &str| s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;");
    let li = |tag: &str, value: Option<&str>| value.map(|v| format!("<{tag}><rdf:Bag><rdf:li>{}</rdf:li></rdf:Bag></{tag}>", escape(v))).unwrap_or_default();
    format!(
        r#"<?xpacket begin="" id="W5M0MpCehiHzreSzNTczkc9d"?>
<x:xmpmeta xmlns:x="adobe:ns:meta/">
 <rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#">
  <rdf:Description rdf:about="" xmlns:dc="http://purl.org/dc/elements/1.1/">{}{}{}</rdf:Description>
  <rdf:Description rdf:about="" xmlns:pdf="http://ns.adobe.com/pdf/1.3/"><pdf:Producer>Fude PDF</pdf:Producer>{}</rdf:Description>
 </rdf:RDF>
</x:xmpmeta>
<?xpacket end="w"?>"#,
        li("dc:title", title),
        li("dc:creator", author),
        li("dc:description", subject),
        li("pdf:Keywords", keywords)
    )
    .into_bytes()
}

#[derive(Clone, Debug, PartialEq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OutlineItem {
    pub title: String,
    pub level: usize,
    pub page: Option<u32>,
}

/// Bookmarks as a flat list; `page` is a 0-based page index when the target resolves.
pub fn outline(doc: &Document, order: &[ObjectId]) -> Vec<OutlineItem> {
    let mut items = Vec::new();
    let mut seen = Vec::new();
    if let Ok(root) = doc.catalog().and_then(|c| c.get(b"Outlines")).and_then(Object::as_reference) {
        if let Ok(first) = doc.get_dictionary(root).and_then(|d| d.get(b"First")).and_then(Object::as_reference) {
            walk_outline(doc, first, 0, order, &mut items, &mut seen);
        }
    }
    items
}

fn walk_outline(doc: &Document, item: ObjectId, level: usize, order: &[ObjectId], items: &mut Vec<OutlineItem>, seen: &mut Vec<ObjectId>) {
    if seen.contains(&item) || seen.len() > 10_000 {
        return;
    }
    seen.push(item);
    let Ok(dict) = doc.get_dictionary(item) else { return };
    let title = dict.get(b"Title").ok().and_then(|o| o.as_str().ok()).map(|b| text_string(b)).unwrap_or_default();
    let page = destination_page(doc, dict, order);
    items.push(OutlineItem { title: title.trim().to_string(), level, page });
    if let Ok(child) = dict.get(b"First").and_then(Object::as_reference) {
        walk_outline(doc, child, level + 1, order, items, seen);
    }
    if let Ok(next) = dict.get(b"Next").and_then(Object::as_reference) {
        walk_outline(doc, next, level, order, items, seen);
    }
}

/// Page object targeted by `/Dest` or `/A /GoTo` of a dictionary, explicit or named.
pub fn link_target_page(doc: &Document, dict: &Dictionary) -> Option<ObjectId> {
    let mut target = dict.get(b"Dest").ok().cloned();
    if target.is_none() {
        if let Ok(action) = dict.get(b"A").and_then(Object::as_dict) {
            match action.get(b"S").and_then(Object::as_name).unwrap_or(b"") {
                b"GoTo" | b"GoToR" => target = action.get(b"D").ok().cloned(),
                _ => {}
            }
        }
    }
    match target? {
        Object::Array(items) => items.first().and_then(|o| o.as_reference().ok()),
        Object::Reference(id) => Some(id),
        Object::String(name, _) => named_destination(doc, &text_string(&name)),
        _ => None,
    }
}

/// Page index targeted by `/Dest` or `/A /GoTo` of a dictionary.
pub fn destination_page(doc: &Document, dict: &Dictionary, order: &[ObjectId]) -> Option<u32> {
    let page = link_target_page(doc, dict)?;
    order.iter().position(|p| *p == page).map(|p| p as u32)
}

fn destination_array_page(object: &Object) -> Option<ObjectId> {
    match object {
        Object::Array(items) => items.first().and_then(|o| o.as_reference().ok()),
        Object::Reference(id) => Some(*id),
        Object::Dictionary(dict) => dict.get(b"D").ok().and_then(destination_array_page),
        _ => None,
    }
}

/// Page object of a named destination, looked up in `/Dests` and in the `/Dests` name tree.
pub fn named_destination(doc: &Document, name: &str) -> Option<ObjectId> {
    let catalog = doc.catalog().ok()?;
    if let Ok(dests) = catalog.get(b"Dests").and_then(Object::as_dict) {
        if let Ok(dest) = dests.get(name.as_bytes()) {
            if let Some(page) = destination_array_page(dest) {
                return Some(page);
            }
        }
    }
    let mut names = Vec::new();
    if let Ok(tree) = catalog.get(b"Names").and_then(Object::as_dict) {
        if let Ok(dests) = tree.get(b"Dests") {
            collect_name_tree(doc, dests, &mut names, 0);
        }
    }
    names.iter().find(|(key, _)| key == name.as_bytes()).and_then(|(_, value)| destination_array_page(value))
}

fn collect_name_tree(doc: &Document, node: &Object, out: &mut Vec<(Vec<u8>, Object)>, depth: usize) {
    if depth > 32 || out.len() > 100_000 {
        return;
    }
    let dict = match node {
        Object::Dictionary(dict) => Some(dict),
        Object::Reference(id) => doc.get_dictionary(*id).ok(),
        _ => None,
    };
    let Some(dict) = dict else { return };
    if let Ok(Object::Array(pairs)) = dict.get(b"Names") {
        for pair in pairs.chunks(2) {
            if pair.len() == 2 {
                if let Ok(key) = pair[0].as_str() {
                    out.push((key.to_vec(), pair[1].clone()));
                }
            }
        }
    }
    if let Ok(Object::Array(kids)) = dict.get(b"Kids") {
        for kid in kids {
            collect_name_tree(doc, kid, out, depth + 1);
        }
    }
}

/// All named destinations with their page targets.
pub fn named_destinations(doc: &Document) -> Vec<(Vec<u8>, ObjectId)> {
    let mut names: Vec<(Vec<u8>, ObjectId)> = Vec::new();
    if let Ok(catalog) = doc.catalog() {
        if let Ok(dests) = catalog.get(b"Dests").and_then(Object::as_dict) {
            for (key, value) in dests.iter() {
                if let Some(page) = destination_array_page(value) {
                    names.push((key.clone(), page));
                }
            }
        }
        if let Ok(tree) = catalog.get(b"Names").and_then(Object::as_dict) {
            if let Ok(dests) = tree.get(b"Dests") {
                let mut entries = Vec::new();
                collect_name_tree(doc, dests, &mut entries, 0);
                names.extend(entries.into_iter().filter_map(|(key, value)| destination_array_page(&value).map(|page| (key, page))));
            }
        }
    }
    names
}

/// Removes named destinations that point to pages that no longer exist.
pub fn remove_named_destinations(doc: &mut Document, stale: &[Vec<u8>]) {
    let Ok(root) = doc.catalog_mut() else { return };
    if let Ok(Object::Dictionary(dests)) = root.get_mut(b"Dests") {
        let stale_keys: Vec<Vec<u8>> = dests.iter().filter(|(key, _)| stale.contains(*key)).map(|(key, _)| key.clone()).collect();
        for key in stale_keys {
            dests.remove(&key);
        }
    }
    let names = match root.get_mut(b"Names") {
        Ok(Object::Dictionary(dict)) => dict,
        _ => return,
    };
    let Ok(Object::Reference(tree)) = names.get_mut(b"Dests") else { return };
    let tree = *tree;
    let mut stack = vec![tree];
    let mut seen = Vec::new();
    while let Some(id) = stack.pop() {
        if seen.contains(&id) || seen.len() > 10_000 {
            continue;
        }
        seen.push(id);
        let Ok(Object::Dictionary(dict)) = doc.get_object_mut(id) else { continue };
        if let Ok(Object::Array(pairs)) = dict.get_mut(b"Names") {
            let mut kept = Vec::with_capacity(pairs.len());
            for pair in pairs.chunks(2) {
                if pair.len() == 2 && pair[0].as_str().is_ok_and(|k| stale.iter().any(|s| s.as_slice() == k)) {
                    continue;
                }
                kept.extend_from_slice(pair);
            }
            *pairs = kept;
        }
        if let Ok(Object::Array(kids)) = dict.get_mut(b"Kids") {
            stack.extend(kids.iter().filter_map(|k| k.as_reference().ok()));
        }
    }
}

/// Creator entry of the original Info dictionary.
pub fn creator(doc: &Document) -> Option<String> {
    doc.trailer.get(b"Info").and_then(Object::as_reference).ok().and_then(|id| doc.get_dictionary(id).ok()).and_then(|info| info_string(info, b"Creator"))
}

/// Corner colour array → `#rrggbb`.
fn color(object: lopdf::Result<&Object>) -> Option<String> {
    let items = object.ok()?.as_array().ok()?;
    let channels: Vec<f32> = items.iter().take(3).map(|i| number(i).unwrap_or(0.0).clamp(0.0, 1.0)).collect();
    match channels.as_slice() {
        [gray] => Some(hex_color(*gray, *gray, *gray)),
        [r, g, b] => Some(hex_color(*r, *g, *b)),
        _ => None,
    }
}

fn border_width(dict: &Dictionary) -> f32 {
    if let Ok(style) = dict.get(b"BS").and_then(Object::as_dict) {
        if let Some(width) = style.get(b"W").ok().and_then(number) {
            return width.max(0.0);
        }
    }
    dict.get(b"Border").and_then(Object::as_array).ok().and_then(|b| b.get(2)).and_then(number).unwrap_or(1.0).max(0.0)
}

fn string_entry(dict: &Dictionary, key: &[u8]) -> String {
    dict.get(key).ok().and_then(|o| o.as_str().ok()).map(|b| text_string(b)).unwrap_or_default()
}

/// Parses `/DA` or `/DS` default appearance: font size and fill colour.
fn appearance(style: &str) -> (f32, String) {
    let tokens: Vec<&str> = style.split_whitespace().collect();
    let channel = |index: usize| tokens.get(index).and_then(|t| t.parse::<f32>().ok()).map(|v| v.clamp(0.0, 1.0));
    let size = tokens.iter().position(|t| *t == "Tf").and_then(|i| i.checked_sub(1)).and_then(|i| tokens.get(i)).and_then(|t| t.parse::<f32>().ok()).filter(|s| s.is_finite() && *s > 0.0).unwrap_or(12.0);
    let mut fill = "#000000".to_string();
    // Operands precede their operator: `0.1 0.25 0.3 rg`, `0 g`, `0 0 0 1 k`.
    for (index, token) in tokens.iter().enumerate() {
        let before = |back: usize| index.checked_sub(back).and_then(channel);
        match (*token, before(3), before(2), before(1), before(4)) {
            ("rg", Some(r), Some(g), Some(b), _) => fill = hex_color(r, g, b),
            ("g", _, _, Some(gray), _) => fill = hex_color(gray, gray, gray),
            ("k", Some(c), Some(m), Some(y), Some(k)) => fill = hex_color((1.0 - c) * (1.0 - k), (1.0 - m) * (1.0 - k), (1.0 - y) * (1.0 - k)),
            _ => {}
        }
    }
    (size, fill)
}

/// Converts one annotation into a model object. Unsupported subtypes return `None` and
/// stay untouched in the file.
pub fn annotation_object(doc: &Document, id: ObjectId, geom: &PageGeom, order: &[ObjectId]) -> Option<Overlay> {
    let dict = doc.get_dictionary(id).ok()?;
    let subtype = dict.get(b"Subtype").and_then(Object::as_name).unwrap_or(b"");
    let rect = geom.to_page_rect(pdf_rect(dict.get(b"Rect").ok()?)?);
    let base = Overlay { id: 0, kind: Kind::Highlight, x: rect.x, y: rect.y, w: rect.w.max(1.0), h: rect.h.max(1.0), color: "#ffce17".to_string(), opacity: 100, angle: 0.0, label: None };
    let opacity = |key: &[u8]| (dict.get(key).ok().and_then(|o| number(o)).unwrap_or(1.0).clamp(0.0, 1.0) * 100.0).round() as u8;
    let text_style = |text: String, size: f32| fude_core::TextStyle { text, size, ..Default::default() };
    Some(match subtype {
        b"Highlight" | b"Underline" | b"StrikeOut" => {
            let quad = dict.get(b"QuadPoints").and_then(Object::as_array).ok().and_then(|q| {
                let values: Vec<f32> = q.iter().take(8).map(number).collect::<Option<_>>()?;
                let xs: Vec<f32> = values.iter().step_by(2).copied().collect();
                let ys: Vec<f32> = values.iter().skip(1).step_by(2).copied().collect();
                Some([xs.iter().copied().fold(f32::INFINITY, f32::min), ys.iter().copied().fold(f32::INFINITY, f32::min), xs.iter().copied().fold(f32::NEG_INFINITY, f32::max), ys.iter().copied().fold(f32::NEG_INFINITY, f32::max)])
            });
            let rect = quad.map(|q| geom.to_page_rect(q)).unwrap_or(rect);
            Overlay {
                kind: match subtype {
                    b"Highlight" => Kind::Highlight,
                    b"Underline" => Kind::Underline,
                    _ => Kind::StrikeOut,
                },
                color: color(dict.get(b"IC")).unwrap_or_else(|| "#ffce17".into()),
                opacity: opacity(b"CA"),
                x: rect.x,
                y: rect.y,
                w: rect.w.max(1.0),
                h: rect.h.max(1.0),
                ..base
            }
        }
        b"Square" | b"Circle" => {
            let shape = ShapeStyle { fill: color(dict.get(b"IC")).unwrap_or_else(|| "none".into()), stroke: color(dict.get(b"C")).unwrap_or_else(|| "#000000".into()), stroke_width: border_width(dict) };
            Overlay { kind: if subtype == b"Square" { Kind::Square(shape) } else { Kind::Circle(shape) }, opacity: opacity(b"CA").max(opacity(b"ca")), ..base }
        }
        b"Ink" => {
            let lines: Vec<Vec<[f32; 2]>> = dict
                .get(b"InkList")
                .and_then(Object::as_array)
                .ok()?
                .iter()
                .filter_map(|stroke| {
                    let values = stroke.as_array().ok()?;
                    let points: Vec<f32> = values.iter().map(number).collect::<Option<_>>()?;
                    if points.len() < 2 {
                        return None;
                    }
                    Some(points.chunks_exact(2).map(|p| { let (x, y) = geom.to_page_point(p[0], p[1]); [x, y] }).collect())
                })
                .collect();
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
            if !left.is_finite() {
                return None;
            }
            let width = border_width(dict).max(0.5);
            let lines: Vec<Vec<[f32; 2]>> = lines.into_iter().map(|stroke| stroke.into_iter().map(|[x, y]| [x - left + width / 2.0, y - top + width / 2.0]).collect()).collect();
            Overlay {
                kind: Kind::Ink(fude_core::Drawing { lines, width }),
                x: left - width / 2.0,
                y: top - width / 2.0,
                w: (right - left).max(1.0) + width,
                h: (bottom - top).max(1.0) + width,
                color: color(dict.get(b"C")).unwrap_or_else(|| "#000000".into()),
                opacity: opacity(b"CA"),
                ..base
            }
        }
        b"Text" => {
            let text = string_entry(dict, b"Contents");
            if text.trim().is_empty() {
                return None;
            }
            Overlay { kind: Kind::Note { text }, color: color(dict.get(b"C")).unwrap_or_else(|| "#ffce17".into()), ..base }
        }
        b"Link" => {
            let mut target = LinkTarget { url: None, page: None };
            if let Ok(action) = dict.get(b"A").and_then(Object::as_dict) {
                match action.get(b"S").and_then(Object::as_name).unwrap_or(b"") {
                    b"URI" => target.url = Some(string_entry(action, b"URI")),
                    b"GoTo" => {}
                    _ => return None,
                }
            }
            if target.url.is_none() {
                target.page = Some(destination_page(doc, dict, order)? + 1);
            }
            Overlay { kind: Kind::Link(target), color: "#6741df".into(), ..base }
        }
        b"FreeText" => {
            let text = string_entry(dict, b"Contents");
            if text.trim().is_empty() {
                return None;
            }
            let (size, fill) = appearance(&string_entry(dict, b"DS"));
            let align = match dict.get(b"Q").and_then(Object::as_i64) {
                Ok(1) => fude_core::Align::Center,
                Ok(2) => fude_core::Align::Right,
                _ => fude_core::Align::Left,
            };
            Overlay { kind: Kind::Text(fude_core::TextStyle { align, ..text_style(text, size) }), color: fill, ..base }
        }
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates_convert_both_ways() {
        assert_eq!(pdf_date_to_iso("D:20240102123456+03'00'"), Some("2024-01-02T12:34:56+03:00".into()));
        assert_eq!(pdf_date_to_iso("D:20240102"), Some("2024-01-02".into()));
        assert_eq!(pdf_date_to_iso("garbage"), None);
        assert_eq!(iso_to_pdf_date("2024-01-02T12:34:56+03:00"), Some("D:20240102123456+03'00'".into()));
        assert_eq!(iso_to_pdf_date("2024-01-02"), Some("D:20240102".into()));
    }

    #[test]
    fn xmp_escapes_markup() {
        let packet = String::from_utf8(xmp_packet(Some("A & B <x>"), None, None, None)).unwrap();
        assert!(packet.contains("<dc:title><rdf:Bag><rdf:li>A &amp; B &lt;x&gt;</rdf:li></rdf:Bag></dc:title>"), "{packet}");
        assert_eq!(xmp_value(&packet, "dc:title").as_deref(), Some("A & B <x>"));
    }

    #[test]
    fn default_appearance_gives_size_and_colour() {
        assert_eq!(appearance("/Helv 0 Tf 0.1 0.25 0.3 rg"), (12.0, "#1a404d".into()));
        assert_eq!(appearance("/TiRo 14 Tf 0 g"), (14.0, "#000000".into()));
        assert_eq!(appearance("/ZaDb 12 Tf"), (12.0, "#000000".into()));
    }
}
