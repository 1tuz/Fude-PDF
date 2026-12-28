//! Reflow local documents into ordinary PDF text and images using the editor's fonts.
use crate::{fonts, geom, images, layers, Face, PdfError, PdfResult};
use fude_core::{Align, ImageRef, Kind, Overlay, TextStyle};
use lopdf::{dictionary, Document, Object};
use roxmltree::Node;
use std::collections::HashMap;
use std::io::{Cursor, Read};
use zip::ZipArchive;

const WIDTH: f32 = 487.0;
const HEIGHT: f32 = 734.0;
const MARGIN: f32 = 54.0;

fn invalid() -> PdfError {
    PdfError::new("badDocument", "Не удалось прочитать документ. Проверьте формат и защиту паролем")
}
fn large() -> PdfError {
    PdfError::new("tooLarge", "Документ слишком большой для импорта")
}

struct Book {
    pages: Vec<Vec<Overlay>>,
    y: f32,
    resources: layers::Resources,
    images: Vec<images::ImageSource>,
}

impl Book {
    fn next(&mut self) -> PdfResult<()> {
        if self.pages.len() >= 500 {
            return Err(large());
        }
        self.pages.push(Vec::new());
        self.y = 0.0;
        Ok(())
    }

    fn place(&mut self, kind: Kind, w: f32, h: f32) -> PdfResult<()> {
        if self.y + h > HEIGHT {
            self.next()?;
        }
        self.pages.last_mut().unwrap().push(Overlay {
            id: 0,
            kind,
            x: MARGIN,
            y: MARGIN + self.y,
            w,
            h,
            color: "#171717".into(),
            opacity: 100,
            angle: 0.0,
            label: None,
        });
        self.y += h;
        Ok(())
    }

    fn paragraph(&mut self, mut style: TextStyle) -> PdfResult<()> {
        if style.text.trim().is_empty() {
            self.y += style.size;
            return Ok(());
        }
        let font = self.resources.loaded_font(Face::for_style(style.font, style.bold))?;
        let fallback = self.resources.loaded_font(Face::Manrope)?;
        // Bound the layout cost of unbroken tokens (e.g. embedded base64).
        if style.text.len() > 256 * 1024 || style.text.split_whitespace().any(|s| s.len() > 1024) {
            return Err(large());
        }
        let layout = fonts::layout(&font, Some(&fallback), &style, WIDTH);
        style.text.clear();
        for line in layout.lines {
            style.text = line.text;
            if !style.text.is_empty() {
                self.place(Kind::Text(style.clone()), WIDTH, layout.line_height)?;
            } else {
                self.y += layout.line_height;
            }
        }
        self.y += 5.0;
        Ok(())
    }

    fn finish(mut self) -> PdfResult<Vec<u8>> {
        if self.pages.iter().all(Vec::is_empty) {
            return Err(PdfError::new(
                "emptyDocument",
                "В документе нет текста или поддерживаемых изображений",
            ));
        }
        let mut doc = Document::with_version("1.5");
        let parent = doc.new_object_id();
        let mut kids = Vec::new();
        for objects in self.pages {
            let page = doc.add_object(dictionary! {
                "Type"=>"Page", "Parent"=>parent, "Resources"=>dictionary!{},
                "MediaBox"=>vec![0.into(),0.into(),595.into(),842.into()]
            });
            let geometry = geom::page_geom(&doc, page)?;
            let (write, refs) = layers::build(&mut doc, &mut self.resources, &geometry, &objects, None, &self.images, false)?;
            layers::install(&mut doc, page, &write, &refs, None)?;
            kids.push(Object::Reference(page));
        }
        doc.objects
            .insert(parent, dictionary! {"Type"=>"Pages","Count"=>kids.len() as i64,"Kids"=>kids}.into());
        let root = doc.add_object(dictionary! {"Type"=>"Catalog","Pages"=>parent});
        doc.trailer.set("Root", root);
        let mut out = Vec::new();
        doc.save_to(&mut out)?;
        Ok(out)
    }
}

type Package<'a> = ZipArchive<Cursor<&'a [u8]>>;
fn part(zip: &mut Package, path: &str, limit: u64) -> PdfResult<Vec<u8>> {
    let entry = zip.by_name(path).map_err(|_| invalid())?;
    if entry.size() > limit {
        return Err(large());
    }
    let mut bytes = Vec::new();
    entry.take(limit + 1).read_to_end(&mut bytes).map_err(|_| invalid())?;
    if bytes.len() as u64 > limit {
        return Err(large());
    }
    Ok(bytes)
}

fn xml(bytes: &[u8]) -> PdfResult<roxmltree::Document<'_>> {
    let text = std::str::from_utf8(bytes).map_err(|_| invalid())?;
    roxmltree::Document::parse_with_options(
        text,
        roxmltree::ParsingOptions {
            nodes_limit: 250_000,
            ..Default::default()
        },
    )
    .map_err(|_| invalid())
}

fn attr<'a>(node: Node<'a, '_>, key: &str) -> Option<&'a str> {
    node.attributes().find(|a| a.name() == key).map(|a| a.value())
}

fn office(book: &mut Book, bytes: &[u8], word: bool) -> PdfResult<()> {
    let mut zip = ZipArchive::new(Cursor::new(bytes)).map_err(|_| invalid())?;
    let content = part(&mut zip, if word { "word/document.xml" } else { "content.xml" }, 8 << 20)?;
    let tree = xml(&content)?;
    let body = tree.descendants().find(|n| n.has_tag_name("body")).ok_or_else(invalid)?;
    let mut paths = HashMap::new();
    let rels = "word/_rels/document.xml.rels";
    if word && zip.file_names().flatten().any(|name| name == rels) {
        let data = part(&mut zip, rels, 1 << 20)?;
        for rel in xml(&data)?.root_element().children() {
            if let (Some(id), Some(path)) = (attr(rel, "Id"), attr(rel, "Target")) {
                if path.starts_with("media/") && attr(rel, "TargetMode") != Some("External") {
                    paths.insert(id.to_owned(), format!("word/{path}"));
                }
            }
        }
    }
    let mut remaining = 32 << 20;
    let mut pixels = 40_000_000u64;
    let paragraph = |n: Node| n.has_tag_name("p") || (!word && n.has_tag_name("h"));
    for p in body.descendants().filter(|n| paragraph(*n)) {
        // Text boxes may contain nested paragraphs. Consume their text only once.
        if p.ancestors().take(128).count() == 128 {
            return Err(large());
        }
        if p.ancestors().skip(1).any(paragraph) {
            continue;
        }
        let mut style = TextStyle::default();
        let mut first_run = true;
        let mut special = false;
        for n in p.descendants().skip(1) {
            if !word && n.is_text() {
                style.text.push_str(n.text().unwrap_or_default());
                continue;
            }
            if !n.is_element() {
                continue;
            }
            let val = attr(n, "val").unwrap_or_default();
            match n.tag_name().name() {
                "pStyle" if val.starts_with("Heading") || val == "Title" => {
                    style.bold = true;
                    style.size = if val == "Heading1" || val == "Title" { 20.0 } else { 16.0 };
                }
                "jc" => {
                    style.align = match val {
                        "center" => Align::Center,
                        "right" | "end" => Align::Right,
                        _ => Align::Left,
                    }
                }
                "sz" if first_run => {
                    if let Ok(sz) = val.parse::<u16>() {
                        style.size = (sz as f32 / 2.0).clamp(6.0, 72.0);
                    }
                }
                "b" if first_run => style.bold = !matches!(val, "0" | "false"),
                "i" if first_run => style.italic = !matches!(val, "0" | "false"),
                "t" if word => {
                    style.text.push_str(n.text().unwrap_or_default());
                    first_run = false;
                }
                "s" if !word => style
                    .text
                    .push_str(&" ".repeat(attr(n, "c").and_then(|v| v.parse().ok()).unwrap_or(1usize).min(100))),
                "tab" => style.text.push('\t'),
                "br" if attr(n, "type") == Some("page") => {
                    if !style.text.is_empty() {
                        book.paragraph(style.clone())?;
                        style.text.clear();
                    }
                    book.next()?;
                    special = true;
                }
                "br" | "cr" | "line-break" => style.text.push('\n'),
                "blip" | "image" => {
                    let path = if word {
                        attr(n, "embed").and_then(|id| paths.get(id).map(String::as_str))
                    } else {
                        attr(n, "href").filter(|path| path.starts_with("Pictures/"))
                    };
                    let Some(path) = path else { continue };
                    let data = part(&mut zip, path, remaining)?;
                    remaining -= data.len() as u64;
                    let Ok(reader) = image::ImageReader::new(Cursor::new(&data)).with_guessed_format() else {
                        continue;
                    };
                    let Ok((w, h)) = reader.into_dimensions() else { continue };
                    pixels = pixels.checked_sub(w as u64 * h as u64).ok_or_else(large)?;
                    let image = images::load(data)?;
                    if !style.text.is_empty() {
                        book.paragraph(style.clone())?;
                        style.text.clear();
                    }
                    let scale = (WIDTH / w as f32).min(HEIGHT / h as f32).min(0.75);
                    let src = book.images.len() as u32;
                    book.images.push(image);
                    book.place(Kind::Image(ImageRef { src }), w as f32 * scale, h as f32 * scale)?;
                    book.y += 6.0;
                    special = true;
                }
                _ => {}
            }
        }
        if p.has_tag_name("h") {
            style.bold = true;
            style.size = 18.0;
        }
        if !special || !style.text.is_empty() {
            book.paragraph(style)?;
        }
    }
    Ok(())
}

pub fn document_to_pdf(bytes: &[u8], format: &str) -> PdfResult<Vec<u8>> {
    let mut book = Book {
        pages: vec![vec![]],
        y: 0.0,
        resources: Default::default(),
        images: vec![],
    };
    match format {
        "docx" | "odt" => office(&mut book, bytes, format == "docx")?,
        "txt" | "md" => {
            if bytes.len() > 2 << 20 {
                return Err(large());
            }
            let text = std::str::from_utf8(bytes).map_err(|_| PdfError::new("encoding", "Сохраните текст в кодировке UTF-8"))?;
            if text.contains('\0') {
                return Err(invalid());
            }
            let text = text.trim_start_matches('\u{feff}').replace("\r\n", "\n").replace('\r', "\n");
            for line in text.lines() {
                let mut style = TextStyle::default();
                let mut value = line;
                if format == "md" {
                    let title = line.trim_start_matches('#');
                    let depth = line.len() - title.len();
                    if (1..=6).contains(&depth) && title.starts_with(' ') {
                        value = title.trim_start();
                        style.bold = true;
                        style.size = 22.0 - depth as f32;
                    }
                }
                style.text = value.to_string();
                book.paragraph(style)?;
            }
        }
        _ => return Err(invalid()),
    }
    book.finish()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::Session;
    use std::io::Write;

    fn package(parts: &[(&str, &[u8])]) -> Vec<u8> {
        let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
        for (path, data) in parts {
            zip.start_file(*path, zip::write::SimpleFileOptions::default()).unwrap();
            zip.write_all(data).unwrap();
        }
        zip.finish().unwrap().into_inner()
    }

    #[test]
    fn odt_spans_and_image() {
        let content = r#"<office:document-content xmlns:office="urn:o" xmlns:text="urn:t" xmlns:draw="urn:d" xmlns:xlink="urn:x">
        <office:body><office:text><text:h>Заголовок</text:h><text:p>Один <text:span>и два</text:span></text:p>
        <text:p><draw:image xlink:href="Pictures/a.png"/></text:p></office:text></office:body></office:document-content>"#;
        let input = package(&[
            ("content.xml", content.as_bytes()),
            ("Pictures/a.png", include_bytes!("../../../web/public/fude.png")),
        ]);
        let mut session = Session::open(document_to_pdf(&input, "odt").unwrap(), None).unwrap();
        let text = session.text().unwrap();
        assert!(text[0].contains("Заголовок") && text[0].contains("Один и два"));
        assert_eq!(session.page_images(1).unwrap().len(), 1);
    }

    #[test]
    fn word_runs_page_break_and_relationship() {
        let content = r#"<w:document xmlns:w="urn:w" xmlns:a="urn:a" xmlns:r="urn:r"><w:body>
        <w:p><w:r><w:t>Один &amp; </w:t></w:r><w:r><w:t>два</w:t><w:br w:type="page"/><w:t>Три</w:t></w:r></w:p>
        <w:p><w:r><a:blip r:embed="img"/></w:r></w:p></w:body></w:document>"#;
        let rels = br#"<Relationships><Relationship Id="img" Target="media/pic.png"/></Relationships>"#;
        let input = package(&[
            ("word/document.xml", content.as_bytes()),
            ("word/_rels/document.xml.rels", rels),
            ("word/media/pic.png", include_bytes!("../../../web/public/fude.png")),
        ]);
        let mut session = Session::open(document_to_pdf(&input, "docx").unwrap(), None).unwrap();
        let text = session.text().unwrap();
        assert_eq!(text.len(), 2);
        assert!(text[0].contains("Один & два") && text[1].contains("Три"));
        assert_eq!(session.page_images(2).unwrap().len(), 1);
    }
}
