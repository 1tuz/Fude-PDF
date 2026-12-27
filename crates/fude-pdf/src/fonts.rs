//! Embedded TrueType fonts (SIL Open Font License, see `fonts/`) and the text layout
//! shared by the PDF writer and the interface. Text stays text in the saved file: the
//! fonts are embedded as CIDFontType2 with a ToUnicode map, so Cyrillic can be found,
//! selected and copied in any viewer.
use std::collections::BTreeMap;

use lopdf::{dictionary, Object, ObjectId, Stream};
use ttf_parser::Face as TtfFace;

use crate::{PdfError, PdfResult};

pub const MANROPE: &[u8] = include_bytes!("../fonts/Manrope-Regular.ttf");
pub const MANROPE_BOLD: &[u8] = include_bytes!("../fonts/Manrope-Bold.ttf");
pub const PRATA: &[u8] = include_bytes!("../fonts/Prata-Regular.ttf");

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Face {
    Manrope,
    ManropeBold,
    Prata,
}

impl Face {
    pub fn data(self) -> &'static [u8] {
        match self {
            Face::Manrope => MANROPE,
            Face::ManropeBold => MANROPE_BOLD,
            Face::Prata => PRATA,
        }
    }

    pub fn postscript_name(self) -> &'static str {
        match self {
            Face::Manrope => "Manrope-Regular",
            Face::ManropeBold => "Manrope-Bold",
            Face::Prata => "Prata-Regular",
        }
    }

    pub fn for_style(font: fude_core::Font, bold: bool) -> Face {
        match font {
            fude_core::Font::Manrope if bold => Face::ManropeBold,
            fude_core::Font::Manrope => Face::Manrope,
            fude_core::Font::Prata => Face::Prata,
        }
    }
}

pub struct Font {
    pub face: Face,
    parsed: TtfFace<'static>,
    /// Advance of every glyph in em units (1 em = `units_per_em`).
    advances: Vec<f32>,
    pub units_per_em: f32,
    /// Ascent and descent in em units (descent is negative).
    pub ascent: f32,
    pub descent: f32,
    pub cap_height: f32,
    /// Glyph bounding box in em units, as `x0 y0 x1 y1` (y up).
    pub bbox: [f32; 4],
    /// Character of every mapped glyph, for the ToUnicode map.
    reverse: BTreeMap<u16, char>,
}

/// Glyph id → character from the font's preferred `cmap` subtable.
fn unicode_map(parsed: &TtfFace) -> BTreeMap<u16, char> {
    let mut map = BTreeMap::new();
    if let Some(table) = parsed.tables().cmap {
        let subtables = table.subtables;
        for index in 0..subtables.len() {
            let Some(sub) = subtables.get(index) else { continue };
            sub.codepoints(|code| {
                if let (Some(ch), Some(glyph)) = (char::from_u32(code), sub.glyph_index(code)) {
                    map.entry(glyph.0).or_insert(ch);
                }
            });
            if !map.is_empty() {
                break;
            }
        }
    }
    map
}

impl Font {
    pub fn load(face: Face) -> PdfResult<Font> {
        let parsed = TtfFace::parse(face.data(), 0).map_err(|_| PdfError::new("font", "Не удалось прочитать встроенный шрифт"))?;
        let units_per_em = parsed.units_per_em() as f32;
        let ascender = parsed.ascender() as f32 / units_per_em;
        let descender = parsed.descender() as f32 / units_per_em;
        let box_ = parsed.global_bounding_box();
        let cap_height = parsed.capital_height().map(|v| v as f32 / units_per_em).unwrap_or(0.7);
        let reverse = unicode_map(&parsed);
        let advances = (0..parsed.number_of_glyphs())
            .map(|index| parsed.glyph_hor_advance(ttf_parser::GlyphId(index as u16)).unwrap_or(0) as f32 / units_per_em)
            .collect();
        Ok(Font {
            face,
            parsed,
            advances,
            units_per_em,
            ascent: if ascender > 0.0 { ascender } else { 0.9 },
            descent: if descender < 0.0 { descender } else { -0.2 },
            cap_height,
            reverse,
            bbox: [box_.x_min as f32 / units_per_em, box_.y_min as f32 / units_per_em, box_.x_max as f32 / units_per_em, box_.y_max as f32 / units_per_em],
        })
    }

    pub fn glyph(&self, ch: char) -> Option<u32> {
        self.parsed.glyph_index(ch).map(|g| u32::from(g.0))
    }

    pub fn advance(&self, glyph: u32) -> f32 {
        self.advances.get(glyph as usize).copied().unwrap_or(0.0)
    }

    /// Advance of a character in em units; characters missing from the font get a space's width.
    pub fn char_advance(&self, ch: char) -> f32 {
        match self.glyph(ch) {
            Some(glyph) => self.advance(glyph),
            None => 0.3,
        }
    }

    pub fn number_of_glyphs(&self) -> u32 {
        u32::from(self.parsed.number_of_glyphs())
    }

    fn unicode(&self, glyph: u32) -> Option<char> {
        self.reverse.get(&(glyph as u16)).copied()
    }

    /// `/W` array with the width of every glyph in 1/1000 em.
    fn widths(&self) -> Object {
        let mut list = Vec::new();
        for (index, width) in self.advances.iter().enumerate() {
            list.push(Object::Integer(index as i64));
            list.push(Object::Array(vec![Object::Real((*width * 1000.0).round() as f64)]));
        }
        Object::Array(list)
    }

    /// ToUnicode CMap: glyph id → Unicode for every mapped glyph.
    fn to_unicode(&self) -> Vec<u8> {
        let mut out = String::from(
            "/CIDInit /ProcSet findresource begin\n12 dict begin\nbegincmap\n/CIDSystemInfo << /Registry (Adobe) /Ordering (UCS) /Supplement 0 >> def\n/CMapName /Adobe-Identity-UCS def\n/CMapType 2 def\n1 begincodespacerange\n<0000> <FFFF>\nendcodespacerange\n",
        );
        let mut entries: Vec<String> = Vec::new();
        for glyph in 0..self.number_of_glyphs() {
            if let Some(code) = self.unicode(glyph) {
                let mut units = [0u16; 2];
                let units: &[u16] = if code.len_utf16() == 1 { units[..1].copy_from_slice(&[code as u16]); &units[..1] } else { code.encode_utf16(&mut units); &units };
                let hex: String = units.iter().map(|u| format!("{u:04X}")).collect();
                entries.push(format!("<{glyph:04X}> <{hex}>"));
            }
        }
        for chunk in entries.chunks(100) {
            out.push_str(&format!("{} beginbfchar\n{}\nendbfchar\n", chunk.len(), chunk.join("\n")));
        }
        out.push_str("endcmap\nCMapName currentdict /CMap defineresource pop\nend\nend\n");
        out.into_bytes()
    }
}

/// Font objects created once per document and shared by all pages.
#[derive(Clone, Debug)]
pub struct FontObjects {
    pub font: ObjectId,
    pub resource: Vec<u8>,
}

/// Writes the font dictionary tree for a face and returns the Type0 font object.
pub fn embed_font(doc: &mut lopdf::Document, face: Face, font: &Font) -> PdfResult<FontObjects> {
    let name = face.postscript_name();
    let mut file_stream = Stream::new(dictionary! { "Length1" => face.data().len() as i64 }, face.data().to_vec());
    file_stream.compress()?;
    let file = doc.add_object(Object::Stream(file_stream.with_compression(false)));
    // Descriptor values are in 1/1000 of the text space, the scale of `/W`, whatever
    // the units per em of the font file are (PDF 32000-1:2008, 9.2.2, 9.7.4.3).
    let scale = 1000.0;
    let bbox = font.bbox;
    let descriptor = doc.add_object(Object::Dictionary(dictionary! {
        "Type" => "FontDescriptor",
        "FontName" => name,
        "Flags" => 32,
        "FontBBox" => Object::Array(vec![Object::Real((bbox[0] * scale).round() as f64), Object::Real((bbox[1] * scale).round() as f64), Object::Real((bbox[2] * scale).round() as f64), Object::Real((bbox[3] * scale).round() as f64)]),
        "ItalicAngle" => 0,
        "Ascent" => Object::Real((font.ascent * scale).round() as f64),
        "Descent" => Object::Real((font.descent * scale).round() as f64),
        "CapHeight" => Object::Real((font.cap_height * scale).round() as f64),
        "StemV" => Object::Real((80.0 * scale / 1000.0).round() as f64),
        "FontFile2" => file,
    }));
    let tounicode = doc.add_object(Object::Stream(Stream::new(dictionary! {}, font.to_unicode())));
    let cid_font = doc.add_object(Object::Dictionary(dictionary! {
        "Type" => "Font",
        "Subtype" => "CIDFontType2",
        "BaseFont" => name,
        "CIDSystemInfo" => Object::Dictionary(dictionary! {
            "Registry" => Object::String(b"Adobe".to_vec(), lopdf::StringFormat::Literal),
            "Ordering" => Object::String(b"Identity".to_vec(), lopdf::StringFormat::Literal),
            "Supplement" => 0,
        }),
        "FontDescriptor" => descriptor,
        "DW" => 1000,
        "W" => font.widths(),
        "CIDToGIDMap" => "Identity",
    }));
    let font_id = doc.add_object(Object::Dictionary(dictionary! {
        "Type" => "Font",
        "Subtype" => "Type0",
        "BaseFont" => name,
        "Encoding" => "Identity-H",
        "DescendantFonts" => Object::Array(vec![cid_font.into()]),
        "ToUnicode" => tounicode,
    }));
    Ok(FontObjects { font: font_id, resource: format!("/{}", resource_name(face)).into_bytes() })
}

/// Per-page Unicode mapping for invisible OCR, including characters missing from the font.
pub fn embed_ocr_font(doc: &mut lopdf::Document, base: &FontObjects, font: &Font, chars: impl Iterator<Item = char>) -> PdfResult<(ObjectId, BTreeMap<char, u16>)> {
    let chars: std::collections::BTreeSet<char> = chars.collect();
    let mut codes = BTreeMap::new();
    for (index, ch) in chars.into_iter().enumerate() {
        let id = u16::try_from(index + 1).map_err(|_| crate::PdfError::new("tooLarge", "Слишком много разных символов OCR на странице"))?;
        codes.insert(ch, id);
    }
    let mut cmap = String::from("/CIDInit /ProcSet findresource begin\n12 dict begin\nbegincmap\n/CIDSystemInfo << /Registry (Adobe) /Ordering (UCS) /Supplement 0 >> def\n/CMapName /FudeOCR-UCS def\n/CMapType 2 def\n1 begincodespacerange\n<0000> <FFFF>\nendcodespacerange\n");
    let mut mappings = Vec::with_capacity(codes.len());
    let mut gids = vec![0u8; (codes.len() + 1) * 2];
    let mut widths = Vec::with_capacity(codes.len() * 2);
    for (&ch, &cid) in &codes {
        let glyph = font.glyph(ch).unwrap_or(0);
        let gid = u16::try_from(glyph).unwrap_or(0).to_be_bytes();
        gids[usize::from(cid) * 2..usize::from(cid) * 2 + 2].copy_from_slice(&gid);
        let width = if glyph == 0 { 1000.0 } else { (font.advance(glyph) * 1000.0).round() };
        widths.push(Object::Integer(i64::from(cid)));
        widths.push(Object::Array(vec![Object::Real(f64::from(width))]));
        let mut units = [0u16; 2];
        let hex: String = ch.encode_utf16(&mut units).iter().map(|u| format!("{u:04X}")).collect();
        mappings.push(format!("<{cid:04X}> <{hex}>"));
    }
    for chunk in mappings.chunks(100) { cmap.push_str(&format!("{} beginbfchar\n{}\nendbfchar\n", chunk.len(), chunk.join("\n"))); }
    cmap.push_str("endcmap\nCMapName currentdict /CMap defineresource pop\nend\nend\n");
    let mut outer = doc.get_dictionary(base.font)?.clone();
    let cid_id = outer.get(b"DescendantFonts")?.as_array()?.first().ok_or_else(|| crate::PdfError::new("font", "Не найден шрифт OCR"))?.as_reference()?;
    let mut descendant = doc.get_dictionary(cid_id)?.clone();
    let map_id = doc.add_object(Object::Stream(Stream::new(dictionary! {}, gids)));
    descendant.set("CIDToGIDMap", map_id);
    descendant.set("W", Object::Array(widths));
    let descendant_id = doc.add_object(Object::Dictionary(descendant));
    let unicode_id = doc.add_object(Object::Stream(Stream::new(dictionary! {}, cmap.into_bytes())));
    outer.set("DescendantFonts", Object::Array(vec![descendant_id.into()]));
    outer.set("ToUnicode", unicode_id);
    let font_id = doc.add_object(Object::Dictionary(outer));
    Ok((font_id, codes))
}

/// Name under which a face is registered in page resources.
pub fn resource_name(face: Face) -> String {
    format!("Fude{}", face.postscript_name().replace('-', ""))
}

/// One character of a laid line: glyph id, advance in em units and the font it comes from.
#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LaidGlyph {
    pub id: u32,
    pub advance: f32,
    pub face: Face,
}

/// One laid-out line.
#[derive(Clone, Debug, PartialEq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LaidLine {
    pub glyphs: Vec<LaidGlyph>,
    pub text: String,
    pub width: f32,
}

/// Result of laying text out inside a box.
#[derive(Clone, Debug, PartialEq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TextLayout {
    pub lines: Vec<LaidLine>,
    /// Distance between baselines of neighbouring lines, in page units.
    pub line_height: f32,
    /// Baseline of the first line measured from the top of the box, in page units.
    pub first_baseline: f32,
    pub width: f32,
    pub height: f32,
}

fn is_break_anywhere(ch: char) -> bool {
    matches!(ch as u32, 0x2E80..=0x9FFF | 0xAC00..=0xD7AF | 0xF900..=0xFAFF | 0xFE30..=0xFE4F | 0xFF00..=0xFFEF | 0x20000..=0x3FFFF)
}

/// Wraps text to the box width greedily: words stay whole, text that breaks anywhere
/// (CJK) breaks between characters, a word wider than the box is cut. Characters the
/// font lacks come from `fallback`, so nothing disappears silently. The interface
/// repeats this algorithm with the same font files, so line breaks match between the
/// editor and the saved PDF.
pub fn layout(font: &Font, fallback: Option<&Font>, style: &fude_core::TextStyle, box_width: f32) -> TextLayout {
    let glyph_of = |ch: char| -> LaidGlyph {
        match font.glyph(ch) {
            Some(id) => LaidGlyph { id, advance: font.advance(id), face: font.face },
            None => match fallback.and_then(|source| source.glyph(ch).map(|id| (source, id))) {
                Some((source, id)) => LaidGlyph { id, advance: source.advance(id), face: source.face },
                None => LaidGlyph { id: 0, advance: font.advance(0), face: font.face },
            },
        }
    };
    let char_width = |ch: char| glyph_of(ch).advance * style.size + style.tracking;
    let string_width = |text: &str| text.chars().map(char_width).sum::<f32>() - if text.is_empty() { 0.0 } else { style.tracking };
    let make_line = |text: &str| LaidLine {
        glyphs: text.chars().map(glyph_of).collect(),
        text: text.to_string(),
        width: string_width(text).max(0.0),
    };
    let mut lines: Vec<LaidLine> = Vec::new();
    for paragraph in style.text.split('\n') {
        // Tokens: whitespace runs and words, CJK characters forming single-character words.
        let mut tokens: Vec<(String, bool)> = Vec::new();
        let mut previous_breakable = false;
        for ch in paragraph.chars() {
            if ch.is_whitespace() {
                let text = if ch == '\t' { "    " } else { " " };
                match tokens.last_mut() {
                    Some((run, true)) => run.push_str(text),
                    _ => tokens.push((text.to_string(), true)),
                }
                previous_breakable = false;
                continue;
            }
            let breakable = is_break_anywhere(ch);
            match tokens.last_mut() {
                Some((word, false)) if !breakable && !previous_breakable => word.push(ch),
                _ => tokens.push((ch.to_string(), false)),
            }
            previous_breakable = breakable;
        }
        let mut line = String::new();
        for (token, is_space) in &tokens {
            if *is_space {
                continue;
            }
            let mut rest = token.as_str();
            loop {
                // A single space separates words of a line; runs of spaces fold into it.
                let fits = string_width(&format!("{line} {rest}")) <= box_width || (line.is_empty() && string_width(rest) <= box_width);
                if fits {
                    if !line.is_empty() {
                        line.push(' ');
                    }
                    line.push_str(rest);
                    break;
                }
                if !line.is_empty() {
                    lines.push(make_line(&line));
                    line.clear();
                    continue;
                }
                // The word alone is wider than the box: as many characters as fit go on a line.
                let chars: Vec<(usize, char)> = rest.char_indices().collect();
                let mut take = chars.len() - 1;
                while take > 0 && string_width(&rest[..chars[take].0]) > box_width {
                    take -= 1;
                }
                if take == 0 {
                    take = 1;
                }
                let cut = chars[take].0;
                lines.push(make_line(&rest[..cut]));
                rest = &rest[cut..];
            }
        }
        lines.push(make_line(&line));
    }
    let line_height = style.size * style.line_height;
    let ascent = font.ascent * style.size;
    let descent = font.descent * style.size;
    let first_baseline = ((line_height - (ascent - descent)) / 2.0 + ascent).max(ascent);
    let width = lines.iter().map(|l| l.width).fold(0.0f32, f32::max);
    let count = lines.len().max(1);
    TextLayout { lines, line_height, first_baseline, width, height: count as f32 * line_height }
}

/// Glyphs of one line in the given font, encoded as a hex string for `Tj`.
pub fn hex_run(line: &LaidLine, face: Face) -> Vec<u8> {
    let mut bytes = Vec::new();
    for glyph in &line.glyphs {
        if glyph.face == face {
            bytes.extend_from_slice(&(glyph.id as u16).to_be_bytes());
        }
    }
    bytes
}

/// The line as consecutive `(font, encoded glyphs)` runs, in drawing order.
pub fn runs(line: &LaidLine) -> Vec<(Face, Vec<u8>)> {
    let mut runs: Vec<(Face, Vec<u8>)> = Vec::new();
    for glyph in &line.glyphs {
        match runs.last_mut() {
            Some((face, bytes)) if *face == glyph.face => bytes.extend_from_slice(&(glyph.id as u16).to_be_bytes()),
            _ => runs.push((glyph.face, (glyph.id as u16).to_be_bytes().to_vec())),
        }
    }
    runs
}

/// Bytes as a PDF hex string `<...>` followed by a space.
pub fn hex_string(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2 + 3);
    out.push('<');
    for byte in bytes {
        out.push_str(&format!("{byte:02X}"));
    }
    out.push_str("> ");
    out
}


/// Builds the dictionary of font metrics the interface needs to place baselines.
pub fn metrics_table(fonts: &BTreeMap<Face, Font>) -> serde_json::Value {
    serde_json::json!(fonts
        .iter()
        .map(|(face, font)| (face.postscript_name(), serde_json::json!({ "ascent": font.ascent, "descent": font.descent, "unitsPerEm": font.units_per_em })))
        .collect::<BTreeMap<_, _>>())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fonts_cover_cyrillic_and_have_metrics() {
        for face in [Face::Manrope, Face::ManropeBold, Face::Prata] {
            let font = Font::load(face).unwrap();
            let coverage = "АБВГДЕЁЖабвгдеёжзийклмнопрстуфхцчшщъыьэюяЯ№«»—–€₽";
            for ch in coverage.chars() {
                // Prata has no `№`; such characters come from Manrope when laying text out.
                if face == Face::Prata && ch == '№' {
                    assert!(font.glyph(ch).is_none());
                    continue;
                }
                assert!(font.glyph(ch).is_some(), "{face:?} lacks {ch}");
            }
            assert!(font.ascent > 0.5 && font.ascent < 1.5 && font.descent < 0.0, "{face:?}");
            assert!(font.advance(font.glyph(' ').unwrap()) > 0.1);
        }
    }

    #[test]
    fn descriptor_values_are_in_thousandths_of_the_text_space() {
        for face in [Face::Manrope, Face::ManropeBold, Face::Prata] {
            let font = Font::load(face).unwrap();
            let mut doc = lopdf::Document::with_version("1.7");
            let objects = embed_font(&mut doc, face, &font).unwrap();
            let descendant = doc.get_dictionary(objects.font).unwrap().get(b"DescendantFonts").unwrap().as_array().unwrap()[0].as_reference().unwrap();
            let descriptor = doc.get_dictionary(descendant).unwrap().get(b"FontDescriptor").unwrap();
            let descriptor = doc.get_dictionary(descriptor.as_reference().unwrap()).unwrap();
            let value = |key: &[u8]| descriptor.get(key).unwrap().as_f32().unwrap();
            // Viewers take ascent, descent and the box from the descriptor in units of 1/1000, like `/W`.
            assert!((value(b"Ascent") / 1000.0 - font.ascent).abs() < 0.01, "{face:?}: ascent {}", value(b"Ascent"));
            assert!((value(b"Descent") / 1000.0 - font.descent).abs() < 0.01, "{face:?}: descent {}", value(b"Descent"));
            assert!((500.0..=1500.0).contains(&value(b"Ascent")) && (-500.0..0.0).contains(&value(b"Descent")), "{face:?}");
            assert!((0.0..=1500.0).contains(&value(b"CapHeight")) && (1.0..=200.0).contains(&value(b"StemV")), "{face:?}");
            let bbox = descriptor.get(b"FontBBox").unwrap().as_array().unwrap();
            assert!(bbox.iter().all(|value| value.as_f32().unwrap().abs() < 3000.0), "{face:?}: {bbox:?}");
        }
    }

    #[test]
    fn layout_wraps_at_words_and_keeps_explicit_breaks() {
        let font = Font::load(Face::Manrope).unwrap();
        let style = fude_core::TextStyle { text: "Семь дней в Японии и поездка к замку".into(), size: 14.0, ..Default::default() };
        let wide = layout(&font, None, &style, 400.0);
        assert_eq!(wide.lines.len(), 1);
        let narrow = layout(&font, None, &style, 100.0);
        assert!(narrow.lines.len() > 2, "{:?}", narrow.lines);
        assert!(narrow.lines.iter().all(|l| l.width <= 100.0 + 0.01), "{:?}", narrow.lines.iter().map(|l| l.width).collect::<Vec<_>>());
        assert_eq!(narrow.lines.iter().map(|l| l.text.clone()).collect::<Vec<_>>().join(" "), style.text);
        let explicit = layout(&font, None, &fude_core::TextStyle { text: "а\nб".into(), size: 10.0, ..Default::default() }, 100.0);
        assert_eq!(explicit.lines.iter().map(|l| l.text.clone()).collect::<Vec<_>>(), vec!["а", "б"]);
    }

    #[test]
    fn cjk_text_breaks_between_characters() {
        let font = Font::load(Face::Manrope).unwrap();
        let laid = layout(&font, None, &fude_core::TextStyle { text: "日本語のテキスト".into(), size: 12.0, ..Default::default() }, 10.0);
        assert!(laid.lines.len() > 1);
        assert_eq!(laid.lines.iter().map(|l| l.text.clone()).collect::<String>(), "日本語のテキスト");
    }

    #[test]
    fn missing_characters_come_from_the_fallback_font() {
        let prata = Font::load(Face::Prata).unwrap();
        let manrope = Font::load(Face::Manrope).unwrap();
        assert!(prata.glyph('№').is_none() && manrope.glyph('№').is_some());
        let style = fude_core::TextStyle { text: "№ 1".into(), size: 12.0, ..Default::default() };
        let laid = layout(&prata, Some(&manrope), &style, 100.0);
        let faces: Vec<Face> = laid.lines[0].glyphs.iter().map(|g| g.face).collect();
        assert_eq!(faces, vec![Face::Manrope, Face::Prata, Face::Prata]);
        assert_eq!(runs(&laid.lines[0]).iter().map(|(face, _)| *face).collect::<Vec<_>>(), vec![Face::Manrope, Face::Prata]);
    }

    #[test]
    fn overlong_words_are_cut_and_spaces_fold() {
        let font = Font::load(Face::Manrope).unwrap();
        let style = fude_core::TextStyle { text: "aaaaaaaaaa  bbb".into(), size: 10.0, ..Default::default() };
        let laid = layout(&font, None, &style, 30.0);
        assert!(laid.lines.len() >= 3, "{:?}", laid.lines.iter().map(|l| l.text.clone()).collect::<Vec<_>>());
        assert!(laid.lines.iter().all(|l| l.width <= 30.0 + 0.01));
        assert_eq!(laid.lines.iter().map(|l| l.text.clone()).collect::<String>(), "aaaaaaaaaabbb");
    }

    #[test]
    fn to_unicode_maps_back_to_the_same_characters() {
        let font = Font::load(Face::Manrope).unwrap();
        let cmap = String::from_utf8(font.to_unicode()).unwrap();
        for ch in "AЯё€".chars() {
            let glyph = font.glyph(ch).unwrap();
            assert!(cmap.contains(&format!("<{glyph:04X}> <{:04X}>", ch as u32)), "{ch}");
        }
    }
}
