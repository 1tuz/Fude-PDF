//! Integration tests on real PDF files (`tests/fixtures`). Every test writes its result
//! into `target/fude-artifacts/`, where `tests/verify_artifacts.py` checks the same files
//! with independent tools (qpdf, pdftotext, pikepdf, poppler rendering).
use std::path::PathBuf;
use std::time::Instant;

use fude_core::{Axis, Bookmark, Field, FieldType, Font, ImageRef, Ink, Kind, Metadata, Operation, OcrLayer, OcrWord, Overlay, Rect, Security, TextStyle};
use fude_pdf::forms;
use fude_pdf::geom::page_geom;
use fude_pdf::session::{ExportOptions, ExportResult, Session};
use fude_pdf::{inspect, textops};
use lopdf::{Document, LoadOptions};

const VALID: &[(&str, Option<&str>)] = &[
    ("cyrillic-text.pdf", None),
    ("mixed-sizes.pdf", None),
    ("scan-150dpi.pdf", None),
    ("AcroFormsBasicFields.pdf", None),
    ("AcroFormsRotation.pdf", None),
    ("CombTest.pdf", None),
    ("MultilineFields.pdf", None),
    ("Annotations.pdf", None),
    ("AnnotationTypes.pdf", None),
    ("signed-itext-hello.pdf", None),
    ("encrypted-user.pdf", Some("secret")),
    ("encrypted-owner.pdf", None),
];

fn workspace() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn fixture(name: &str) -> Vec<u8> {
    std::fs::read(workspace().join("tests/fixtures").join(name)).unwrap_or_else(|error| panic!("{name}: {error}"))
}

fn artifacts() -> PathBuf {
    let directory = workspace().join("target/fude-artifacts");
    std::fs::create_dir_all(&directory).unwrap();
    directory
}

fn options() -> ExportOptions {
    ExportOptions { now: Some("2026-12-26T12:00:00+03:00".into()), entropy: vec![7u8; 32], ..Default::default() }
}

fn export(session: &mut Session, name: &str) -> (Vec<u8>, ExportResult) {
    let (bytes, result) = session.export(&options()).unwrap_or_else(|error| panic!("{name}: {error}"));
    std::fs::write(artifacts().join(name), &bytes).unwrap();
    let failed: Vec<String> = result.checks.iter().filter(|check| !check.ok).map(|check| format!("{}: {}", check.name, check.detail)).collect();
    assert!(failed.is_empty(), "{name}: checks failed: {failed:#?}");
    (bytes, result)
}

/// Text of every page of a file as our interpreter reads it.
fn texts(bytes: &[u8], password: Option<&str>) -> Vec<String> {
    Session::open(bytes.to_vec(), password).unwrap().text().unwrap()
}

/// Whether a file is encrypted: lopdf either waits with `/Encrypt` in the trailer (a
/// password is needed) or decrypts an empty user password right away and remembers it.
fn is_encrypted(bytes: &[u8]) -> bool {
    let doc = Document::load_mem(bytes).unwrap();
    doc.encryption_state.is_some() || doc.trailer.has(b"Encrypt")
}

fn opens_with(bytes: &[u8], password: &str) -> bool {
    let mut doc = Document::load_mem(bytes).unwrap();
    // An empty user password is tried during loading; other passwords wait for `decrypt`.
    doc.encryption_state.is_some() || doc.decrypt(password).is_ok()
}

fn object(id: u32, kind: Kind, rect: Rect) -> Overlay {
    Overlay { id, kind, x: rect.x, y: rect.y, w: rect.w, h: rect.h, color: "#142947".into(), opacity: 100, angle: 0.0, label: None }
}

/// The first line of glyphs on a page and the rectangle that covers it.
fn first_line(session: &mut Session, page_id: u32) -> (String, Rect, f32) {
    let glyphs = session.page_text(page_id).unwrap();
    let baseline = glyphs[0].bottom;
    let line: Vec<_> = glyphs.iter().take_while(|glyph| (glyph.bottom - baseline).abs() < 1.0).collect();
    let text = line.iter().map(|glyph| glyph.ch).collect::<String>().trim().to_string();
    let left = line.iter().map(|glyph| glyph.x).fold(f32::INFINITY, f32::min);
    let right = line.iter().map(|glyph| glyph.right).fold(f32::NEG_INFINITY, f32::max);
    let top = line.iter().map(|glyph| glyph.top).fold(f32::INFINITY, f32::min);
    let size = line.iter().map(|glyph| glyph.size).fold(0.0f32, f32::max);
    (text, Rect { x: left - 1.0, y: top - 1.0, w: right - left + 2.0, h: size * 1.3 + 2.0 }, size)
}

fn annotation_counts(doc: &Document) -> Vec<usize> {
    doc.page_iter().map(|page| fude_pdf::layers::page_annotation_ids(doc, page).len()).collect()
}

#[test]
fn every_valid_fixture_opens_and_exports_with_its_text_intact() {
    for (name, password) in VALID {
        let started = Instant::now();
        let bytes = fixture(name);
        let mut session = Session::open(bytes.clone(), *password).unwrap_or_else(|error| panic!("{name}: {error}"));
        let pages = session.core().pages().len();
        let warnings = session.warnings().to_vec();
        let original_text = texts(&bytes, *password);
        let (copy, result) = export(&mut session, &format!("unchanged-{name}"));
        assert_eq!(result.pages, pages, "{name}");
        let copy_text = texts(&copy, *password);
        assert_eq!(original_text, copy_text, "{name}: text changed after an export without edits");
        eprintln!("{name}: {pages} pages, {} → {} bytes, warnings {warnings:?}, {:?}", bytes.len(), copy.len(), started.elapsed());
    }
}

#[test]
fn the_large_standard_with_links_bookmarks_and_encryption_opens() {
    let started = Instant::now();
    let bytes = fixture("adobe-pdf32000-2008.pdf");
    let mut session = Session::open(bytes.clone(), None).unwrap();
    assert_eq!(session.core().pages().len(), 756);
    assert!(session.outline().len() > 500, "{}", session.outline().len());
    let flags = session.flags();
    assert!(flags.encrypted && !flags.copy_allowed, "{flags:?}");
    let (copy, result) = export(&mut session, "unchanged-adobe-pdf32000-2008.pdf");
    assert_eq!(result.pages, 756);
    assert_eq!(Document::load_mem(&copy).unwrap().page_iter().count(), 756);
    eprintln!("adobe spec: {} → {} bytes in {:?}", bytes.len(), copy.len(), started.elapsed());
}

#[test]
fn corrupted_files_are_rejected_without_panicking() {
    for name in ["corrupted-truncated.pdf", "corrupted-garbage.pdf"] {
        match Session::open(fixture(name), None) {
            Ok(_) => panic!("{name} opened"),
            Err(error) => eprintln!("{name}: {} / {}", error.code, error.message),
        }
    }
    assert_eq!(Session::open(b"%PDF-1.7\nnot really a pdf".to_vec(), None).err().expect("expected an error").code, "damaged");
    assert_eq!(Session::open(vec![0u8; 100], None).err().expect("expected an error").code, "notPdf");
    assert_eq!(Session::open(Vec::new(), None).err().expect("expected an error").code, "notPdf");
    assert_eq!(Session::open(fixture("encrypted-user.pdf"), None).err().expect("expected an error").code, "password");
    assert_eq!(Session::open(fixture("encrypted-user.pdf"), Some("wrong")).err().expect("expected an error").code, "password");
    assert!(Session::open(fixture("encrypted-owner.pdf"), None).is_ok(), "an empty user password opens the file");
    let _ = LoadOptions::default();
}

#[test]
fn rotate_move_pages_undo_redo_and_export() {
    let bytes = fixture("cyrillic-text.pdf");
    let original = texts(&bytes, None);
    let mut session = Session::open(bytes, None).unwrap();
    let ids: Vec<u32> = session.core().pages().iter().map(|page| page.id).collect();
    session.apply(Operation::RotatePages { page_ids: vec![ids[1]], degrees: 90 }).unwrap();
    session.apply(Operation::MovePages { page_ids: vec![ids[5]], before: Some(ids[0]) }).unwrap();
    assert!(session.core().view().can_undo && !session.core().view().can_redo);
    let (copy, _) = export(&mut session, "rotate-move.pdf");
    let reordered = texts(&copy, None);
    assert_eq!(reordered, vec![&original[5], &original[0], &original[1], &original[2], &original[3], &original[4]].into_iter().cloned().collect::<Vec<_>>());
    let doc = Document::load_mem(&copy).unwrap();
    let pages: Vec<_> = doc.page_iter().collect();
    let rotate = |index: usize| doc.get_dictionary(pages[index]).unwrap().get(b"Rotate").and_then(|o| o.as_i64()).unwrap_or(0);
    assert_eq!((rotate(0), rotate(2)), (0, 90));
    let (w, h) = session.core().pages()[2].view_size();
    assert!(w > h, "the rotated page is shown landscape: {w}×{h}");

    assert!(session.undo().unwrap());
    assert!(session.undo().unwrap());
    assert!(!session.undo().unwrap());
    assert!(session.core().view().can_redo);
    let (restored, _) = export(&mut session, "rotate-move-undone.pdf");
    assert_eq!(texts(&restored, None), original, "undo restores the content");
    assert!(session.redo().unwrap());
    assert!(session.redo().unwrap());
    assert!(!session.redo().unwrap());
    let (again, _) = export(&mut session, "rotate-move-redone.pdf");
    assert_eq!(texts(&again, None), reordered);
}

#[test]
fn text_and_signatures_are_written_as_text_and_vectors() {
    let mut session = Session::open(fixture("mixed-sizes.pdf"), None).unwrap();
    let page_id = session.core().pages()[0].id;
    let style = TextStyle { text: "Привет, Fude PDF!".into(), font: Font::Manrope, size: 18.0, ..Default::default() };
    let ink = Ink::Drawn { lines: vec![vec![[0.0, 10.0], [20.0, 0.0], [40.0, 25.0], [70.0, 5.0]], vec![[10.0, 30.0], [60.0, 30.0]]], width: 2.5 };
    let objects = vec![
        object(1, Kind::Text(style), Rect { x: 72.0, y: 100.0, w: 300.0, h: 30.0 }),
        object(2, Kind::Signature(ink), Rect { x: 72.0, y: 600.0, w: 180.0, h: 60.0 }),
        object(3, Kind::Signature(Ink::Typed { name: "Антон Ковалёв".into() }), Rect { x: 72.0, y: 680.0, w: 220.0, h: 40.0 }),
        object(4, Kind::Highlight, Rect { x: 72.0, y: 140.0, w: 120.0, h: 20.0 }),
    ];
    session.apply(Operation::AddObjects { page_id, objects }).unwrap();
    let (copy, _) = export(&mut session, "text-signatures.pdf");
    let glyphs = session.page_text(page_id).unwrap();
    let line: String = glyphs.iter().filter(|glyph| glyph.font == "Manrope-Regular" && glyph.top < 110.0).map(|glyph| glyph.ch).collect();
    assert_eq!(line, "Привет, Fude PDF!");
    let first = glyphs.iter().find(|glyph| glyph.font == "Manrope-Regular").unwrap();
    assert!((first.x - 72.0).abs() < 0.6, "{first:?}");
    let doc = Document::load_mem(&copy).unwrap();
    let page = doc.page_iter().next().unwrap();
    let resources = doc.get_dictionary(page).unwrap().get(b"Resources").unwrap().as_dict().unwrap();
    let fonts = resources.get(b"Font").unwrap().as_dict().unwrap();
    let names: Vec<String> = fonts.iter().map(|(name, _)| String::from_utf8_lossy(name).into_owned()).collect();
    assert!(names.iter().any(|name| name == "FudeManropeRegular"), "{names:?}");
    for key in ["FudeManropeRegular"] {
        let id = fonts.get(key.as_bytes()).unwrap().as_reference().unwrap();
        let font = doc.get_dictionary(id).unwrap();
        let descendant = doc.get_dictionary(font.get(b"DescendantFonts").unwrap().as_array().unwrap()[0].as_reference().unwrap()).unwrap();
        let descriptor = doc.get_dictionary(descendant.get(b"FontDescriptor").unwrap().as_reference().unwrap()).unwrap();
        assert!(descriptor.has(b"FontFile2"), "the font is embedded");
        assert!(font.get(b"ToUnicode").is_ok(), "Cyrillic copies and searches correctly");
    }
    assert_eq!(annotation_counts(&doc), vec![1, 0, 0, 0, 0], "the highlight is an annotation until flattened");

    session.apply(Operation::Flatten { page_ids: vec![page_id], fields: false, annotations: true }).unwrap();
    let (flat, _) = export(&mut session, "text-signatures-flat.pdf");
    let doc = Document::load_mem(&flat).unwrap();
    assert_eq!(annotation_counts(&doc), vec![0; 5]);
    let page = doc.page_iter().next().unwrap();
    let content = String::from_utf8_lossy(&doc.get_page_content(page)).into_owned();
    assert!(content.contains("/GSMul gs"), "the flattened highlight uses the multiply state: {content}");
    let states = doc.get_dictionary(page).unwrap().get(b"Resources").unwrap().as_dict().unwrap().get(b"ExtGState").unwrap().as_dict().unwrap();
    let state = doc.get_dictionary(states.get(b"GSMul").unwrap().as_reference().unwrap()).unwrap();
    assert_eq!(state.get(b"BM").unwrap().as_name().unwrap(), b"Multiply");
}

#[test]
fn signature_position_survives_rotation_crop_offset_and_page_rotation() {
    let mut session = Session::open(fixture("mixed-sizes.pdf"), None).unwrap();
    let page_id = session.core().pages()[1].id;
    session.apply(Operation::RotatePages { page_ids: vec![page_id], degrees: 270 }).unwrap();
    let (w, h) = (session.core().pages()[1].width, session.core().pages()[1].height);
    let rect = Rect { x: w - 150.0, y: h - 70.0, w: 120.0, h: 50.0 };
    let signature = Overlay { id: 1, kind: Kind::Signature(Ink::Typed { name: "Подпись".into() }), x: rect.x, y: rect.y, w: rect.w, h: rect.h, color: "#0a1f44".into(), opacity: 70, angle: 0.0, label: None };
    session.apply(Operation::AddObjects { page_id, objects: vec![signature.clone()] }).unwrap();
    let (copy, _) = export(&mut session, "signature-rotated.pdf");
    let doc = Document::load_mem(&copy).unwrap();
    let page = doc.page_iter().nth(1).unwrap();
    let geom = page_geom(&doc, page).unwrap();
    assert_eq!(geom.rotation, 270);
    let glyphs = textops::extract(&doc, page, &geom).unwrap();
    let name: Vec<_> = glyphs.iter().filter(|glyph| glyph.font == "Prata-Regular").collect();
    assert_eq!(name.iter().map(|glyph| glyph.ch).collect::<String>(), "Подпись", "the typed name is vector text on the page");
    let left = name.iter().map(|glyph| glyph.x).fold(f32::INFINITY, f32::min);
    let right = name.iter().map(|glyph| glyph.right).fold(f32::NEG_INFINITY, f32::max);
    let baseline = name[0].bottom;
    // The stretched text fills the frame the way the editor shows it (92 % of the width).
    assert!((left - rect.x).abs() < 2.0 && (right - (rect.x + rect.w * 0.92)).abs() < 2.5, "{left}..{right} vs {:?}", rect);
    assert!(baseline > rect.y + rect.h * 0.7 && baseline < rect.y + rect.h * 0.95, "baseline {baseline} in {:?}", rect);
    // The model object still has its place after export (round trip through the file).
    assert_eq!(session.core().objects(session.core().pages()[1].id)[0].angle, 0.0);
    let _ = inspect::annotation_object;
}

#[test]
fn encrypted_files_keep_or_drop_their_protection() {
    let mut session = Session::open(fixture("encrypted-user.pdf"), Some("secret")).unwrap();
    assert!(session.flags().encrypted);
    let (copy, _) = export(&mut session, "still-encrypted.pdf");
    assert!(is_encrypted(&copy), "the copy keeps the encryption");
    assert!(!opens_with(&copy, "wrong") && opens_with(&copy, "secret"));
    assert_eq!(texts(&copy, Some("secret")), texts(&fixture("encrypted-user.pdf"), Some("secret")));

    session.apply(Operation::SetSecurity { security: Security { user: None, owner: None, permissions: 0 } }).unwrap();
    let (open, _) = export(&mut session, "unencrypted.pdf");
    assert!(!is_encrypted(&open), "the password is removed");
    assert_eq!(texts(&open, None), texts(&fixture("encrypted-user.pdf"), Some("secret")));

    let mut session = Session::open(fixture("encrypted-user.pdf"), Some("secret")).unwrap();
    session.apply(Operation::SetSecurity { security: Security { user: Some("new-pass".into()), owner: Some("boss".into()), permissions: 0 } }).unwrap();
    let (rekeyed, _) = export(&mut session, "rekeyed.pdf");
    assert!(is_encrypted(&rekeyed) && opens_with(&rekeyed, "new-pass") && !opens_with(&rekeyed, "secret"));
    assert_eq!(texts(&rekeyed, Some("new-pass")), texts(&fixture("encrypted-user.pdf"), Some("secret")));

    let mut session = Session::open(fixture("encrypted-owner.pdf"), None).unwrap();
    assert!(!session.flags().print_allowed && !session.flags().modify_allowed);
    let (owner, _) = export(&mut session, "owner-restrictions-kept.pdf");
    assert!(is_encrypted(&owner) && opens_with(&owner, ""), "opens with the empty user password");
    let flags = Session::open(owner, None).unwrap().flags().clone();
    assert!(flags.encrypted && !flags.print_allowed && !flags.modify_allowed && flags.copy_allowed, "{flags:?}");
}

#[test]
fn redaction_removes_the_text_from_the_content_streams() {
    let mut session = Session::open(fixture("cyrillic-text.pdf"), None).unwrap();
    let page_id = session.core().pages()[0].id;
    let (removed, region, _) = first_line(&mut session, page_id);
    assert!(removed.len() > 5, "{removed}");
    let rest_before: String = session.page_text(page_id).unwrap().iter().filter(|glyph| glyph.bottom > region.bottom() + 1.0).map(|glyph| glyph.ch).collect();
    session.apply(Operation::Redact { regions: vec![fude_core::PageRegions { page_id, rects: vec![region] }] }).unwrap();
    assert!(session.take_warnings().is_empty());
    let after = session.page_text(page_id).unwrap();
    let after_text = textops::page_text(&after);
    assert!(!after_text.contains(removed.trim()), "{removed:?} is still in {after_text:?}");
    let rest_after: String = after.iter().filter(|glyph| glyph.bottom > region.bottom() + 1.0).map(|glyph| glyph.ch).collect();
    assert_eq!(rest_before, rest_after, "the rest of the page is untouched");
    let (copy, _) = export(&mut session, "redacted.pdf");
    assert_eq!(texts(&copy, None)[0], after_text);
    // No stream of the file carries the removed line in plain text, UTF-16 or as a
    // literal/hex string of single bytes.
    let doc = Document::load_mem(&copy).unwrap();
    let page = doc.page_iter().next().unwrap();
    let streams = textops::content_streams(&doc, page).unwrap();
    assert!(streams.len() >= 1);
    for id in streams {
        let content = doc.get_object(id).unwrap().as_stream().unwrap().decompressed_content().unwrap();
        let text = String::from_utf8_lossy(&content).to_uppercase();
        for word in removed.split_whitespace().filter(|word| word.chars().count() >= 4) {
            assert!(!text.contains(&word.to_uppercase()), "{word} is still in the stream");
            let hex: String = word.bytes().map(|byte| format!("{byte:02X}")).collect();
            let compact: String = text.chars().filter(|c| c.is_ascii_hexdigit()).collect();
            assert!(!compact.contains(&hex), "{word} is still in the stream as hex");
        }
    }
}

#[test]
fn merging_sources_split_and_duplicate_pages() {
    let mut session = Session::open(fixture("cyrillic-text.pdf"), None).unwrap();
    let (source, count) = session.add_source(fixture("mixed-sizes.pdf"), None).unwrap();
    assert_eq!(count, 5);
    let (w, h, rotation) = session.source_page_size(source, 4).unwrap();
    assert!((w - 842.0).abs() < 1.0 && (h - 1191.0).abs() < 1.0 && rotation == 0, "A3 portrait: {w}×{h}");
    let first = session.core().pages()[0].id;
    session.insert_pages(source, Some(first), vec![4, 0]).unwrap();
    assert_eq!(session.core().pages().len(), 8);
    let (w, h) = session.core().pages()[0].view_size();
    assert!(h > w && (h - 1191.0).abs() < 1.0, "A3 portrait first: {w}×{h}");
    session.apply(Operation::SplitPage { page_id: first, axis: Axis::Vertical, at: 0.5 }).unwrap();
    assert_eq!(session.core().pages().len(), 9);
    session.apply(Operation::DuplicatePages { page_ids: vec![session.core().pages()[8].id] }).unwrap();
    let (copy, result) = export(&mut session, "merged-split-duplicated.pdf");
    assert_eq!(result.pages, 10);
    let doc = Document::load_mem(&copy).unwrap();
    let pages: Vec<_> = doc.page_iter().collect();
    assert_eq!(pages.len(), 10);
    let (w, h) = page_geom(&doc, pages[2]).unwrap().size();
    assert!((w - 297.6).abs() < 1.0 && (h - 841.9).abs() < 1.0, "the left half of the A4 page: {w}×{h}");
    let (w, h) = page_geom(&doc, pages[3]).unwrap().size();
    assert!((w - 297.6).abs() < 1.0 && (h - 841.9).abs() < 1.0, "the right half of the A4 page: {w}×{h}");
    assert_eq!(session.text().unwrap().len(), 10);
}

#[test]
fn forms_are_read_filled_and_flattened() {
    let mut session = Session::open(fixture("AcroFormsBasicFields.pdf"), None).unwrap();
    let fields: Vec<Field> = session.core().view().fields.into_iter().map(|(_, field)| field).collect();
    assert!(fields.len() >= 18, "{}", fields.len());
    assert!(fields.iter().any(|field| field.field_type == FieldType::Checkbox) && fields.iter().any(|field| field.field_type == FieldType::Combobox));
    let text_field = fields.iter().find(|field| field.field_type == FieldType::Text).unwrap().clone();
    session.apply(Operation::SetFieldValue { name: text_field.name.clone(), value: "Ковалёв Антон".into(), export: None }).unwrap();
    let (copy, _) = export(&mut session, "form-filled.pdf");
    let doc = Document::load_mem(&copy).unwrap();
    let values: Vec<Field> = forms::read(&doc, &session.order()).unwrap().into_values().flatten().collect();
    assert_eq!(values.iter().find(|field| field.name == text_field.name).map(|field| field.value.as_str()), Some("Ковалёв Антон"));

    let page_id = session.core().pages()[0].id;
    session.apply(Operation::Flatten { page_ids: vec![page_id], fields: true, annotations: true }).unwrap();
    let (flat, _) = export(&mut session, "form-flattened.pdf");
    let doc = Document::load_mem(&flat).unwrap();
    assert!(forms::read(&doc, &session.order()).unwrap().values().all(Vec::is_empty), "no fields remain");
    assert!(forms::read(&doc, &session.order()).unwrap().len() <= 1);
}

#[test]
fn new_fields_bookmarks_and_metadata_are_written() {
    let mut session = Session::open(fixture("cyrillic-text.pdf"), None).unwrap();
    let page_id = session.core().pages()[1].id;
    session.apply(Operation::AddFields { page_id, fields: vec![Field { name: "ФИО".into(), field_type: FieldType::Text, x: 72.0, y: 100.0, w: 200.0, h: 24.0, value: String::new(), options: Vec::new(), export: None, multiline: false }] }).unwrap();
    session.apply(Operation::AddFields { page_id, fields: vec![Field { name: "Согласен".into(), field_type: FieldType::Checkbox, x: 72.0, y: 140.0, w: 16.0, h: 16.0, value: "Yes".into(), options: Vec::new(), export: Some("Yes".into()), multiline: false }] }).unwrap();
    session.apply(Operation::AddFields { page_id, fields: vec![Field { name: "Город".into(), field_type: FieldType::Combobox, x: 72.0, y: 180.0, w: 150.0, h: 22.0, value: "Казань".into(), options: vec!["Москва".into(), "Казань".into(), "Самара".into()], export: None, multiline: false }] }).unwrap();
    let ids: Vec<u32> = session.core().pages().iter().map(|page| page.id).collect();
    session.apply(Operation::SetBookmarks { items: vec![Bookmark { title: "Начало".into(), page_id: ids[0], level: 0 }, Bookmark { title: "Глава 1".into(), page_id: ids[1], level: 1 }] }).unwrap();
    session.apply(Operation::SetMetadata { metadata: Metadata { title: Some("Путеводитель по Японии".into()), author: Some("Fude PDF".into()), ..Default::default() } }).unwrap();
    let (copy, _) = export(&mut session, "fields-bookmarks-metadata.pdf");
    let doc = Document::load_mem(&copy).unwrap();
    let values: Vec<Field> = forms::read(&doc, &session.order()).unwrap().into_values().flatten().collect();
    assert_eq!(values.len(), 3, "{values:?}");
    assert_eq!(values.iter().find(|field| field.name == "Согласен").map(|field| field.value.as_str()), Some("Yes"));
    // The options are read back as they were written: they reach the file as UTF-16, not as raw bytes.
    let list = values.iter().find(|field| field.name == "Город").unwrap();
    assert_eq!(list.value, "Казань");
    assert_eq!(list.options.iter().map(String::as_str).collect::<Vec<_>>(), vec!["Москва", "Казань", "Самара"]);
    for object in doc.objects.values() {
        let Ok(dictionary) = object.as_dict() else { continue };
        if dictionary.get(b"FT").is_ok_and(|kind| kind.as_name().is_ok_and(|kind| kind == b"Ch")) {
            let options = dictionary.get(b"Opt").unwrap().as_array().unwrap();
            assert!(options.iter().all(|option| matches!(option, lopdf::Object::String(bytes, lopdf::StringFormat::Hexadecimal) if bytes.starts_with(&[0xFE, 0xFF]))), "{options:?}");
        }
    }
    // The descriptor of every embedded font speaks in thousandths of the text space.
    for object in doc.objects.values() {
        let Ok(descriptor) = object.as_dict() else { continue };
        if descriptor.get(b"Type").is_ok_and(|kind| kind.as_name().is_ok_and(|kind| kind == b"FontDescriptor")) {
            let ascent = descriptor.get(b"Ascent").unwrap().as_f32().unwrap();
            assert!((600.0..=1300.0).contains(&ascent), "{ascent}");
        }
    }
    let outline = inspect::outline(&doc, &session.order());
    assert_eq!(outline.iter().map(|item| item.title.as_str()).collect::<Vec<_>>(), vec!["Начало", "Глава 1"]);
    let info = inspect::metadata(&doc);
    assert_eq!(info.title.as_deref(), Some("Путеводитель по Японии"));
}

#[test]
fn annotations_of_a_real_file_survive_round_trip() {
    let bytes = fixture("Annotations.pdf");
    let original = Document::load_mem(&bytes).unwrap();
    let before = annotation_counts(&original);
    let subtypes = |doc: &Document| -> Vec<Vec<String>> {
        doc.page_iter().map(|page| fude_pdf::layers::page_annotation_ids(doc, page).iter().map(|id| String::from_utf8_lossy(doc.get_dictionary(*id).unwrap().get(b"Subtype").unwrap().as_name().unwrap()).into_owned()).collect()).collect()
    };
    let before_subtypes = subtypes(&original);
    let mut session = Session::open(bytes, None).unwrap();
    let converted: usize = session.core().view().objects.values().map(Vec::len).sum();
    assert!(converted > 0, "highlight, square, circle and freetext annotations become model objects");
    let full_text = session.text().unwrap();
    assert!(full_text[0].contains("Lorem ipsum") && full_text[0].contains("uppercase Δ"), "free text is still on the page");
    let (copy, _) = export(&mut session, "annotations-roundtrip.pdf");
    let copy_doc = Document::load_mem(&copy).unwrap();
    let after = annotation_counts(&copy_doc);
    // Highlight, Circle and Square stay annotations (now editable); FreeText became page text.
    assert_eq!(after.iter().sum::<usize>(), before.iter().sum::<usize>() - 1, "{before:?} → {after:?}");
    let after_subtypes = subtypes(&copy_doc);
    assert_eq!(after_subtypes[0].iter().filter(|s| *s != "FreeText").count(), after_subtypes[0].len());
    assert!(after_subtypes[0].iter().any(|s| s == "Highlight") && after_subtypes[0].iter().any(|s| s == "Link") && after_subtypes[0].iter().any(|s| s == "Line"));
    let _ = before_subtypes;
    // Opening the copy and saving it again loses nothing.
    let mut again = Session::open(copy.clone(), None).unwrap();
    let (twice, _) = export(&mut again, "annotations-roundtrip-twice.pdf");
    assert_eq!(texts(&twice, None), texts(&copy, None));
    assert_eq!(annotation_counts(&Document::load_mem(&twice).unwrap()), after);
    // Deleting one object removes exactly its annotation.
    let (page_id, objects) = session.core().view().objects.iter().find(|(_, list)| !list.is_empty()).map(|(id, list)| (*id, list.clone())).unwrap();
    session.apply(Operation::RemoveObjects { page_id, ids: vec![objects[0].id] }).unwrap();
    let (copy, _) = export(&mut session, "annotations-one-removed.pdf");
    let mut after_removal = annotation_counts(&Document::load_mem(&copy).unwrap());
    let index = session.core().pages().iter().position(|page| page.id == page_id).unwrap();
    after_removal[index] += 1;
    assert_eq!(after_removal, after, "{after_removal:?} vs {after:?}");
}

#[test]
fn ocr_layer_makes_a_scan_searchable() {
    let mut session = Session::open(fixture("scan-150dpi.pdf"), None).unwrap();
    assert!(session.text().unwrap()[0].trim().is_empty(), "a scan has no text");
    let page_id = session.core().pages()[0].id;
    let layer = OcrLayer {
        language: "rus+eng".into(),
        confidence: 91.5,
        words: vec![
            OcrWord { text: "Путеводитель".into(), x: 100.0, y: 80.0, w: 200.0, h: 24.0, confidence: 93.0 },
            OcrWord { text: "по".into(), x: 310.0, y: 80.0, w: 24.0, h: 24.0, confidence: 95.0 },
            OcrWord { text: "Японии".into(), x: 345.0, y: 80.0, w: 110.0, h: 24.0, confidence: 90.0 },
        ],
    };
    session.apply(Operation::SetOcr { page_id, layer }).unwrap();
    let (copy, _) = export(&mut session, "scan-with-ocr.pdf");
    let doc = Document::load_mem(&copy).unwrap();
    let page = doc.page_iter().next().unwrap();
    let geom = page_geom(&doc, page).unwrap();
    let glyphs = textops::extract(&doc, page, &geom).unwrap();
    assert!(glyphs.iter().all(|glyph| glyph.hidden), "OCR text is invisible");
    assert_eq!(textops::page_text(&glyphs).trim(), "Путеводитель по Японии");
    let first = glyphs.first().unwrap();
    assert!((first.x - 100.0).abs() < 1.5 && first.top >= 79.0 && first.top <= 86.0 && first.bottom > 95.0 && first.bottom <= 106.0, "{first:?}");
    // Text added to a recognised page stays visible: the invisible layer does not leak into it.
    session.apply(Operation::AddObjects { page_id, objects: vec![object(7, Kind::Text(TextStyle { text: "Видимый текст".into(), size: 18.0, ..Default::default() }), Rect { x: 100.0, y: 200.0, w: 300.0, h: 30.0 })] }).unwrap();
    let (copy, _) = export(&mut session, "scan-ocr-and-text.pdf");
    let doc = Document::load_mem(&copy).unwrap();
    let page = doc.page_iter().next().unwrap();
    let geom = page_geom(&doc, page).unwrap();
    let glyphs = textops::extract(&doc, page, &geom).unwrap();
    let shown: String = glyphs.iter().filter(|glyph| !glyph.hidden).map(|glyph| glyph.ch).collect();
    assert!(shown.contains("Видимый текст"), "the added text is visible: {glyphs:?}");
    let streams = textops::content_streams(&doc, page).unwrap();
    let layer = streams.iter().map(|id| doc.get_object(*id).unwrap().as_stream().unwrap().get_plain_content().unwrap()).collect::<Vec<_>>().concat();
    assert!(layer.windows(4).any(|w| w == b"0 Tr"), "the layer resets the text rendering mode");
    session.apply(Operation::RemoveOcr { page_ids: vec![page_id] }).unwrap();
    let (copy, _) = export(&mut session, "scan-ocr-removed.pdf");
    let after_ocr_removal = texts(&copy, None);
    assert!(after_ocr_removal[0].contains("Видимый текст"));
    assert!(!after_ocr_removal[0].contains("Путеводитель"));
}

#[test]
fn pdfa_output_declares_itself() {
    let mut session = Session::open(fixture("cyrillic-text.pdf"), None).unwrap();
    let mut options = options();
    options.pdfa = true;
    let (copy, result) = session.export(&options).unwrap();
    std::fs::write(artifacts().join("pdfa.pdf"), &copy).unwrap();
    assert!(result.checks.iter().all(|check| check.ok), "{:?}", result.checks);
    let doc = Document::load_mem(&copy).unwrap();
    let catalog = doc.catalog().unwrap();
    let intents = catalog.get(b"OutputIntents").unwrap().as_array().unwrap();
    let intent = doc.get_dictionary(intents[0].as_reference().unwrap()).unwrap();
    assert_eq!(intent.get(b"S").unwrap().as_name().unwrap(), b"GTS_PDFA1");
    let profile = doc.get_object(intent.get(b"DestOutputProfile").unwrap().as_reference().unwrap()).unwrap().as_stream().unwrap();
    let profile = profile.decompressed_content().unwrap();
    assert_eq!(&profile[36..40], b"acsp", "an ICC profile");
    assert_eq!(u32::from_be_bytes(profile[0..4].try_into().unwrap()) as usize, profile.len());
    let stream = doc.get_object(catalog.get(b"Metadata").unwrap().as_reference().unwrap()).unwrap().as_stream().unwrap();
    let xmp = String::from_utf8_lossy(&stream.decompressed_content().unwrap()).into_owned();
    assert!(xmp.contains("<pdfaid:part>2</pdfaid:part>") && xmp.contains("pdfaid:conformance>B"), "{xmp}");
}

#[test]
fn compression_shrinks_a_scan_but_keeps_pages() {
    let bytes = fixture("scan-150dpi.pdf");
    let mut session = Session::open(bytes.clone(), None).unwrap();
    session.apply(Operation::Compress { quality: 50, max_dpi: 100 }).unwrap();
    let (copy, result) = export(&mut session, "scan-compressed.pdf");
    assert!(result.compressed.is_some());
    assert!(copy.len() < bytes.len() * 3 / 4, "{} vs {}", copy.len(), bytes.len());
    assert_eq!(Document::load_mem(&copy).unwrap().page_iter().count(), 6);
}

#[test]
fn a_part_of_a_scanned_page_is_really_removed() {
    let mut session = Session::open(fixture("scan-150dpi.pdf"), None).unwrap();
    let page_id = session.core().pages()[0].id;
    let whole = session.page_images(page_id).unwrap().remove(0);
    let region = Rect { x: whole.x + 40.0, y: whole.y + 300.0, w: whole.w - 80.0, h: 150.0 };
    session.apply(Operation::Redact { regions: vec![fude_core::PageRegions { page_id, rects: vec![region] }] }).unwrap_or_else(|error| panic!("{error}"));
    let (copy, _) = export(&mut session, "scan-redacted.pdf");
    let reopened = Session::open(copy, None).unwrap();
    let image = reopened.page_images(page_id).unwrap().remove(0);
    let lopdf::Object::Stream(stream) = reopened.document().get_object(textops::unpack_id(image.xobject)).unwrap() else { panic!("not a stream") };
    assert_eq!(stream.dict.get(b"Filter").unwrap().as_name().unwrap(), b"FlateDecode", "the JPEG became a stream of samples");
    let size = |key: &[u8]| stream.dict.get(key).unwrap().as_i64().unwrap() as usize;
    let (width, height, components) = (size(b"Width"), size(b"Height"), 3);
    let pixels = stream.get_plain_content().unwrap();
    assert_eq!(pixels.len(), width * height * components);
    // The sum of the samples of a pixel: 765 is paper white.
    let pixel = |x: usize, y: usize| -> u16 { pixels[(y * width + x) * components..(y * width + x) * components + components].iter().map(|sample| u16::from(*sample)).sum() };
    // A point of the page, in pixels of the scan.
    let inside = |x: f32, y: f32| (((x - whole.x) / whole.w * width as f32) as usize, ((y - whole.y) / whole.h * height as f32) as usize);
    // The middle of the region is paper, in the file and not only on the screen.
    let (x, y) = inside(region.x + region.w / 2.0, region.y + region.h / 2.0);
    assert_eq!(pixel(x, y), 765, "white inside the region");
    // The strip of text above the region kept its lines.
    let (_, top) = inside(region.x, region.y - 150.0);
    let (_, bottom) = inside(region.x, region.y - 10.0);
    let inked = (top..bottom).map(|y| (0..width).filter(|x| pixel(*x, y) < 640).count()).sum::<usize>();
    assert!(inked > 2000, "only {inked} dark pixels are left above the region");
}

#[test]
fn compare_reports_added_text() {
    let mut session = Session::open(fixture("cyrillic-text.pdf"), None).unwrap();
    let page_id = session.core().pages()[2].id;
    let style = TextStyle { text: "Новая строка для сравнения".into(), size: 14.0, ..Default::default() };
    session.apply(Operation::AddObjects { page_id, objects: vec![object(1, Kind::Text(style), Rect { x: 72.0, y: 500.0, w: 260.0, h: 24.0 })] }).unwrap();
    let (copy, _) = export(&mut session, "compare-changed.pdf");
    let a = Document::load_mem(&fixture("cyrillic-text.pdf")).unwrap();
    let b = Document::load_mem(&copy).unwrap();
    let comparison = fude_pdf::compare::compare(&a, &b).unwrap();
    assert!(!comparison.same);
    assert!(comparison.changes.iter().any(|change| change.kind == "added" && change.after.contains("Новая строка")), "{:?}", comparison.changes);
}

#[test]
fn text_editing_removes_the_old_and_writes_the_new_text() {
    let mut session = Session::open(fixture("cyrillic-text.pdf"), None).unwrap();
    let page_id = session.core().pages()[0].id;
    let (old, region, size) = first_line(&mut session, page_id);
    let replacement = object(9, Kind::Text(TextStyle { text: "Заголовок заменён".into(), size, ..Default::default() }), Rect { x: region.x + 1.0, y: region.y + 1.0, w: region.w, h: region.h });
    session.apply(Operation::ReplaceText { page_id, edits: vec![fude_core::TextEdit { region, replacement: Some(replacement), continuation: Vec::new() }] }).unwrap();
    let after = session.text().unwrap();
    assert!(after[0].lines().any(|line| line.contains("Заголовок заменён")), "{}", after[0]);
    assert!(!after[0].contains(old.trim()), "{old} is still in {}", after[0]);
    let (copy, _) = export(&mut session, "text-replaced.pdf");
    assert_eq!(texts(&copy, None), after);
}

#[test]
fn operation_log_survives_serialization_and_replay() {
    let mut session = Session::open(fixture("cyrillic-text.pdf"), None).unwrap();
    let ids: Vec<u32> = session.core().pages().iter().map(|page| page.id).collect();
    session.apply(Operation::RotatePages { page_ids: vec![ids[0]], degrees: 180 }).unwrap();
    let style = TextStyle { text: "Заметка".into(), size: 12.0, ..Default::default() };
    session.apply(Operation::AddObjects { page_id: ids[1], objects: vec![object(5, Kind::Text(style), Rect { x: 10.0, y: 10.0, w: 100.0, h: 20.0 })] }).unwrap();
    session.apply(Operation::DeletePages { page_ids: vec![ids[5]] }).unwrap();
    let log = session.core().log().to_vec();
    let json = serde_json::to_string(&log).unwrap();
    let restored: Vec<Operation> = serde_json::from_str(&json).unwrap();
    assert_eq!(restored, log);
    let mut other = Session::open(fixture("cyrillic-text.pdf"), None).unwrap();
    for operation in restored {
        other.apply(operation).unwrap();
    }
    assert_eq!(other.text().unwrap(), session.text().unwrap());
    let (a, _) = export(&mut session, "replay-a.pdf");
    let (b, _) = export(&mut other, "replay-b.pdf");
    assert_eq!(a, b, "the same commands give the same file");
}

#[test]
fn viewer_base_follows_structure_and_content_commands() {
    let mut session = Session::open(fixture("cyrillic-text.pdf"), None).unwrap();
    assert!(session.base_dirty(), "the viewer needs a copy before anything is shown");
    let base = session.export_base().unwrap();
    assert_eq!(Document::load_mem(&base).unwrap().page_iter().count(), 6);
    assert!(!session.base_dirty());
    let ids: Vec<u32> = session.core().pages().iter().map(|page| page.id).collect();
    let (width, height) = (session.render(ids[1]).unwrap().crop[2], session.render(ids[1]).unwrap().crop[3]);
    session.apply(Operation::RotatePages { page_ids: vec![ids[1]], degrees: 90 }).unwrap();
    session.apply(Operation::SplitPage { page_id: ids[1], axis: Axis::Vertical, at: 0.25 }).unwrap();
    assert!(!session.base_dirty(), "structure commands leave the base copy valid");
    let renders = session.renders();
    assert_eq!(renders.len(), 7);
    assert_eq!(renders[1].1.crop, [0.0, 0.0, width * 0.25, height]);
    assert!((renders[2].1.crop[0] - width * 0.25).abs() < 0.01 && (renders[2].1.crop[2] - width * 0.75).abs() < 0.01, "{:?}", renders[2].1);
    let (source, _) = session.add_source(fixture("mixed-sizes.pdf"), None).unwrap();
    session.insert_pages(source, Some(ids[0]), vec![1]).unwrap();
    let renders = session.renders();
    assert_eq!(renders.len(), 8);
    assert_eq!((renders[0].1.doc, renders[0].1.index), (source + 1, 1), "the inserted page comes from the other file");
    assert!(!session.source_bytes(source).unwrap().is_empty());
    // A content command makes the copy stale; the next one maps pages by position.
    session.apply(Operation::Flatten { page_ids: vec![ids[2]], fields: false, annotations: true }).unwrap();
    assert!(session.base_dirty());
    let base = session.export_base().unwrap();
    assert_eq!(session.base_version(), 2);
    let renders = session.renders();
    assert!(renders.iter().enumerate().all(|(index, (_, render))| render.doc == 0 && render.index as usize == index), "{renders:?}");
    std::fs::write(artifacts().join("viewer-base.pdf"), &base).unwrap();
    // Undo replays the history; the copy is written again because it shows edited content.
    session.undo().unwrap();
    assert!(session.base_dirty());
    let base = session.export_base().unwrap();
    assert_eq!(Document::load_mem(&base).unwrap().page_iter().count(), 8);
}

#[test]
fn base_copy_shows_content_without_the_objects_of_the_model() {
    let mut session = Session::open(fixture("cyrillic-text.pdf"), None).unwrap();
    let page_id = session.core().pages()[0].id;
    let style = TextStyle { text: "Только для модели".into(), size: 14.0, ..Default::default() };
    session.apply(Operation::AddObjects { page_id, objects: vec![object(900, Kind::Text(style), Rect { x: 10.0, y: 10.0, w: 200.0, h: 30.0 }), object(901, Kind::Highlight, Rect { x: 10.0, y: 60.0, w: 100.0, h: 20.0 })] }).unwrap();
    let base = session.export_base().unwrap();
    let base_text = texts(&base, None);
    assert!(!base_text[0].contains("Только для модели"), "the model draws the text itself");
    assert!(base_text[0].lines().count() >= 3, "the text of the file stays: {}", base_text[0]);
    let doc = Document::load_mem(&base).unwrap();
    let page = doc.page_iter().next().unwrap();
    let ours: Vec<_> = fude_pdf::session::page_annotation_ids(&doc, page).into_iter().filter(|annot| doc.get_dictionary(*annot).unwrap().get(b"NM").ok().and_then(|value| value.as_name().ok()).is_some_and(|name| name.starts_with(b"fude-"))).collect();
    assert_eq!(ours.len(), 1, "the highlight is an annotation");
    let flags = doc.get_dictionary(ours[0]).unwrap().get(b"F").ok().and_then(|value| value.as_i64().ok()).unwrap_or(0);
    assert_eq!(flags & 34, 34, "hidden and no-view in the copy for the viewer");
    // The working document keeps everything: the export still has both objects.
    let (copy, _) = export(&mut session, "base-then-export.pdf");
    let after = texts(&copy, None);
    assert!(after[0].contains("Только для модели"));
    let doc = Document::load_mem(&copy).unwrap();
    let page = doc.page_iter().next().unwrap();
    assert!(fude_pdf::session::page_annotation_ids(&doc, page).iter().any(|annot| doc.get_dictionary(*annot).unwrap().get(b"Subtype").unwrap().as_name().unwrap() == b"Highlight"));
}

#[test]
fn a_placed_scan_image_can_be_replaced_and_restored() {
    let mut session = Session::open(fixture("scan-150dpi.pdf"), None).unwrap();
    let page_id = session.core().pages()[0].id;
    let images = session.page_images(page_id).unwrap();
    let whole = images.iter().find(|image| image.w > 500.0 && image.h > 700.0).expect("the page is one full-page scan");
    assert!(whole.x.abs() < 2.0 && (whole.x + whole.w - 595.68).abs() < 2.0, "{whole:?}");
    let png = {
        let image = image::RgbaImage::from_pixel(64, 48, image::Rgba([200, 40, 40, 255]));
        let mut out = Vec::new();
        image.write_to(&mut std::io::Cursor::new(&mut out), image::ImageFormat::Png).unwrap();
        out
    };
    let src = session.add_image(png).unwrap();
    session.apply(Operation::ReplaceImage { page_id, xobject: whole.xobject, occurrence: whole.occurrence, src }).unwrap();
    assert!(session.base_dirty(), "the viewer must draw the page again");
    let (copy, _) = export(&mut session, "image-replaced.pdf");
    let reopened = Session::open(copy, None).unwrap();
    let after = reopened.page_images(page_id).unwrap();
    assert_eq!(after.len(), images.len());
    let replaced = after.iter().find(|image| image.occurrence == whole.occurrence).unwrap();
    assert_ne!(replaced.xobject, whole.xobject, "another XObject is drawn in its place");
    assert_eq!((replaced.x, replaced.y, replaced.w, replaced.h), (whole.x, whole.y, whole.w, whole.h), "the new image fills the old place");
    let lopdf::Object::Stream(stream) = reopened.document().get_object(textops::unpack_id(replaced.xobject)).unwrap() else { panic!("not a stream") };
    assert_eq!((stream.dict.get(b"Width").unwrap().as_i64().unwrap(), stream.dict.get(b"Height").unwrap().as_i64().unwrap()), (64, 48));
    // The other pages are untouched and undo brings the scan back.
    assert_eq!(reopened.page_images(2).unwrap()[0].xobject, session.page_images(2).unwrap()[0].xobject);
    session.undo().unwrap();
    assert_eq!(session.page_images(page_id).unwrap()[0].xobject, whole.xobject);
    assert!(session.base_dirty());
}

#[test]
fn removing_last_bookmark_survives_reorder_and_undo() {
    let mut source = Session::open(fixture("cyrillic-text.pdf"), None).unwrap();
    let id = source.core().pages()[0].id;
    source.apply(Operation::SetBookmarks { items: vec![Bookmark { title: "Закладка".into(), page_id: id, level: 0 }] }).unwrap();
    let (bytes, _) = source.export(&options()).unwrap();
    let mut session = Session::open(bytes, None).unwrap();
    assert_eq!(session.outline().len(), 1);
    session.apply(Operation::SetBookmarks { items: vec![] }).unwrap();
    assert!(session.outline().is_empty());
    let pages: Vec<_> = session.core().pages().iter().map(|p| p.id).collect();
    session.apply(Operation::MovePages { page_ids: vec![pages[1]], before: Some(pages[0]) }).unwrap();
    let (copy, _) = session.export(&options()).unwrap();
    assert!(Session::open(copy, None).unwrap().outline().is_empty());
    assert!(session.undo().unwrap());
    assert!(session.undo().unwrap());
    assert_eq!(session.outline().len(), 1);
    assert!(session.redo().unwrap());
    assert!(session.outline().is_empty());
}

#[test]
fn failed_layer_write_is_retried_on_next_export() {
    let mut session = Session::open(fixture("mixed-sizes.pdf"), None).unwrap();
    let page_id = session.core().pages()[0].id;
    let rect = Rect { x: 10.0, y: 10.0, w: 40.0, h: 40.0 };
    session.apply(Operation::AddObjects { page_id, objects: vec![object(1, Kind::Text(TextStyle { text: "existing layer".into(), size: 12.0, ..Default::default() }), rect)] }).unwrap();
    session.export(&options()).unwrap();
    session.apply(Operation::AddObjects { page_id, objects: vec![object(2, Kind::Image(ImageRef { src: 999 }), rect)] }).unwrap();
    assert_eq!(session.export(&options()).err().map(|error| error.code).as_deref(), Some("missingImage"));
    assert_eq!(session.export(&options()).err().map(|error| error.code).as_deref(), Some("missingImage"));
}

#[test]
fn text_continuation_is_written_on_next_page_and_undone() {
    let mut session = Session::open(fixture("cyrillic-text.pdf"), None).unwrap();
    let ids: Vec<_> = session.core().pages().iter().map(|p| p.id).collect();
    let existing = object(0, Kind::Text(TextStyle { text: "Существующая надпись".into(), size: 12.0, ..Default::default() }), Rect { x: 40.0, y: 80.0, w: 240.0, h: 30.0 });
    session.apply(Operation::AddObjects { page_id: ids[1], objects: vec![existing] }).unwrap();
    session.page_text(ids[1]).unwrap();
    let (old, region, size) = first_line(&mut session, ids[0]);
    let replacement = object(0, Kind::Text(TextStyle { text: "Первая часть".into(), size, ..Default::default() }), Rect { x: region.x, y: region.y, w: 200.0, h: 30.0 });
    let continuation = object(0, Kind::Text(TextStyle { text: "Продолжение абзаца".into(), size, ..Default::default() }), Rect { x: 40.0, y: 40.0, w: 300.0, h: 30.0 });
    session.apply(Operation::ReplaceText { page_id: ids[0], edits: vec![fude_core::TextEdit { region, replacement: Some(replacement), continuation: vec![fude_core::ops::Continuation { page_id: ids[1], object: continuation }] }] }).unwrap();
    let (bytes, _) = session.export(&options()).unwrap();
    let text = texts(&bytes, None);
    assert!(!text[0].contains(old.trim()));
    assert!(text[0].contains("Первая часть"), "{}", text[0]);
    assert!(text[1].contains("Продолжение абзаца"), "{}", text[1]);
    assert!(session.undo().unwrap());
    let (bytes, _) = session.export(&options()).unwrap();
    let undone = texts(&bytes, None);
    assert!(undone[0].contains(old.trim()));
    assert!(!undone[1].contains("Продолжение абзаца"));
    assert!(session.redo().unwrap());
    let (bytes, _) = session.export(&options()).unwrap();
    assert!(texts(&bytes, None)[1].contains("Продолжение абзаца"));
}

fn package_text(bytes: Vec<u8>, path: &str) -> String {
    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(bytes)).unwrap();
    let mut text = String::new();
    std::io::Read::read_to_string(&mut zip.by_name(path).unwrap(), &mut text).unwrap();
    text
}

#[test]
fn office_exports_keep_ocr_lines_table_cells_and_visible_text_after_reopen() {
    let mut session = Session::open(fixture("scan-150dpi.pdf"), None).unwrap();
    let page_id = session.core().pages()[0].id;
    let words = [("Товар", 40.0, 100.0), ("Цена", 220.0, 100.0), ("Яблоки", 40.0, 130.0), ("150", 220.0, 130.0), ("Итого", 40.0, 160.0), ("150", 220.0, 160.0)]
        .into_iter().map(|(text, x, y)| OcrWord { text: text.into(), x, y, w: 60.0, h: 16.0, confidence: 95.0 }).collect();
    session.apply(Operation::SetOcr { page_id, layer: OcrLayer { language: "rus".into(), words, confidence: 95.0 } }).unwrap();
    session.apply(Operation::AddObjects { page_id, objects: vec![object(30, Kind::Text(TextStyle { text: "Примечание".into(), size: 12.0, ..Default::default() }), Rect { x: 40.0, y: 200.0, w: 160.0, h: 20.0 })] }).unwrap();
    for round in 0..2 {
        let doc = package_text(session.to_docx(None).unwrap(), "word/document.xml");
        for word in ["Товар", "Цена", "Яблоки", "Итого", "Примечание"] { assert!(doc.contains(word), "round {round}: missing {word} in {doc}"); }
        assert_eq!(doc.matches("150").count(), 2, "round {round}: {doc}");
        let sheet = package_text(session.to_xlsx().unwrap(), "xl/worksheets/sheet1.xml");
        for cell in ["A1", "B1", "A2", "B2", "A3", "B3"] { assert!(sheet.contains(&format!("r=\"{cell}\"")), "round {round}: missing {cell}: {sheet}"); }
        assert!(sheet.contains("Примечание") && sheet.contains("Яблоки"));
        assert!(sheet.contains(r#"<c r="B2"><v>150</v></c>"#), "numeric cell missing: {sheet}");
        if round == 0 { let (pdf, _) = session.export(&options()).unwrap(); session = Session::open(pdf, None).unwrap(); }
    }
}

#[test]
fn office_exports_exclude_removed_and_replaced_text() {
    let mut session = Session::open(fixture("cyrillic-text.pdf"), None).unwrap();
    let page_id = session.core().pages()[0].id;
    let (old, region, size) = first_line(&mut session, page_id);
    let replacement = object(900, Kind::Text(TextStyle { text: "Новый заголовок".into(), size, ..Default::default() }), Rect { x: region.x + 1.0, y: region.y + 1.0, w: region.w, h: region.h });
    session.apply(Operation::ReplaceText { page_id, edits: vec![fude_core::TextEdit { region, replacement: Some(replacement), continuation: Vec::new() }] }).unwrap();
    for package in [package_text(session.to_docx(None).unwrap(), "word/document.xml"), package_text(session.to_xlsx().unwrap(), "xl/worksheets/sheet1.xml")] {
        assert!(package.contains("Новый заголовок"), "{package}");
        assert!(!package.contains(old.trim()), "Old text remains in converted file: {old}");
    }
}

#[test]
fn ocr_redaction_does_not_leak_into_office_exports() {
    let mut session = Session::open(fixture("scan-150dpi.pdf"), None).unwrap();
    let page_id = session.core().pages()[0].id;
    let words = vec![
        OcrWord { text: "СЕКРЕТНАЯФРАЗА".into(), x: 50.0, y: 300.0, w: 140.0, h: 18.0, confidence: 90.0 },
        OcrWord { text: "Сохранённаястрока".into(), x: 50.0, y: 350.0, w: 160.0, h: 18.0, confidence: 90.0 },
    ];
    session.apply(Operation::SetOcr { page_id, layer: OcrLayer { language: "rus".into(), words, confidence: 90.0 } }).unwrap();
    assert!(package_text(session.to_docx(None).unwrap(), "word/document.xml").contains("СЕКРЕТНАЯФРАЗА"));
    let region = Rect { x: 45.0, y: 295.0, w: 150.0, h: 28.0 };
    let replacement = object(900, Kind::Text(TextStyle { text: "Замена".into(), size: 12.0, ..Default::default() }), region);
    let err = session.apply(Operation::ReplaceText { page_id, edits: vec![fude_core::TextEdit { region, replacement: Some(replacement), continuation: Vec::new() }] }).unwrap_err();
    assert_eq!(err.code, "ocrEdit");
    session.apply(Operation::Redact { regions: vec![fude_core::PageRegions { page_id, rects: vec![region] }] }).unwrap();
    for round in 0..2 {
        for package in [package_text(session.to_docx(None).unwrap(), "word/document.xml"), package_text(session.to_xlsx().unwrap(), "xl/worksheets/sheet1.xml")] {
            assert!(!package.contains("СЕКРЕТНАЯФРАЗА"), "redacted OCR appears in Office export");
            assert!(package.contains("Сохранённаястрока"), "remaining OCR text missing in round {round}");
        }
        if round == 0 { let (pdf, _) = session.export(&options()).unwrap(); session = Session::open(pdf, None).unwrap(); }
    }
}

#[test]
fn replacing_reopened_ocr_does_not_restore_old_text_in_office() {
    let mut session = Session::open(fixture("scan-150dpi.pdf"), None).unwrap();
    let page_id = session.core().pages()[0].id;
    let word = OcrWord { text: "СТАРОЕСЛОВО".into(), x: 50.0, y: 300.0, w: 140.0, h: 18.0, confidence: 90.0 };
    session.apply(Operation::SetOcr { page_id, layer: OcrLayer { language: "rus".into(), words: vec![word], confidence: 90.0 } }).unwrap();
    let (pdf, _) = session.export(&options()).unwrap();
    let mut reopened = Session::open(pdf, None).unwrap();
    let region = Rect { x: 45.0, y: 295.0, w: 150.0, h: 28.0 };
    let replacement = object(900, Kind::Text(TextStyle { text: "НОВОЕСЛОВО".into(), size: 12.0, ..Default::default() }), region);
    reopened.apply(Operation::ReplaceText { page_id, edits: vec![fude_core::TextEdit { region, replacement: Some(replacement), continuation: Vec::new() }] }).unwrap();
    for package in [package_text(reopened.to_docx(None).unwrap(), "word/document.xml"), package_text(reopened.to_xlsx().unwrap(), "xl/worksheets/sheet1.xml")] {
        assert!(!package.contains("СТАРОЕСЛОВО"));
        assert!(package.contains("НОВОЕСЛОВО"));
    }
}
