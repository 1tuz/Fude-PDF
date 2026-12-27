use std::path::PathBuf;
use std::process::Command;
use fude_core::{OcrLayer, OcrWord, Operation};
use fude_pdf::session::{ExportOptions, Session};

#[test]
fn japanese_ocr_survives_export_and_independent_extraction() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let input = std::fs::read(root.join("tests/fixtures/scan-150dpi.pdf")).unwrap();
    let mut session = Session::open(input, None).unwrap();
    let page = session.core().pages()[0].id;
    let words = vec!["日本語の文章", "東京", "𠮷野家", "Привет", "English"];
    let layer = OcrLayer { language: "jpn+rus+eng".into(), confidence: 95.0, words: words.iter().enumerate().map(|(i, text)| OcrWord { text: (*text).into(), x: 50.0, y: 80.0 + i as f32 * 30.0, w: 200.0, h: 20.0, confidence: 95.0 }).collect() };
    session.apply(Operation::SetOcr { page_id: page, layer }).unwrap();
    let (bytes, _) = session.export(&ExportOptions { entropy: vec![7;32], ..Default::default() }).unwrap();
    let mut reopened = Session::open(bytes.clone(), None).unwrap();
    let text = reopened.text().unwrap().remove(0);
    for word in &words { assert!(text.contains(word), "missing {word}: {text:?}"); }
    assert!(reopened.page_text(page).unwrap().iter().all(|glyph| glyph.hidden));
    let path = root.join("target").join(format!("japanese-ocr-{}.pdf", std::process::id()));
    struct RemoveOnDrop(PathBuf);
    impl Drop for RemoveOnDrop { fn drop(&mut self) { let _ = std::fs::remove_file(&self.0); } }
    let _cleanup = RemoveOnDrop(path.clone());
    std::fs::write(&path, bytes).unwrap();
    let result = Command::new("pdftotext").arg(&path).arg("-").output();
    let pdfjs = root.join("web/node_modules/pdfjs-dist/legacy/build/pdf.mjs");
    if pdfjs.exists() {
        let script = r#"import { readFileSync } from 'node:fs'; import { pathToFileURL } from 'node:url'; const {getDocument}=await import(pathToFileURL(process.argv[1])); const task=getDocument({data:new Uint8Array(readFileSync(process.argv[2])),disableFontFace:true}); const doc=await task.promise; const page=await doc.getPage(1); const text=(await page.getTextContent()).items.map(item=>item.str).join(' '); for(const word of ['日本語の文章','東京','𠮷野家','Привет','English']) if(!text.includes(word)) throw Error('missing '+word+': '+text); await task.destroy();"#;
        let js = Command::new("node").args(["--input-type=module", "-e", script]).arg(&pdfjs).arg(&path).output();
        match js { Ok(output) => assert!(output.status.success(), "PDF.js: {}", String::from_utf8_lossy(&output.stderr)), Err(error) if error.kind() == std::io::ErrorKind::NotFound => eprintln!("node unavailable; PDF.js extraction skipped"), Err(error) => panic!("node failed: {error}") }
    } else { eprintln!("PDF.js unavailable; PDF.js extraction skipped"); }
    let _ = std::fs::remove_file(&path);
    match result {
        Ok(result) => {
            assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
            let text = String::from_utf8(result.stdout).unwrap();
            for word in &words { assert!(text.contains(word), "Poppler missing {word}: {text:?}"); }
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => eprintln!("pdftotext is unavailable; independent extraction skipped"),
        Err(error) => panic!("pdftotext failed: {error}"),
    }
}

#[test]
fn bundled_visible_fonts_do_not_cover_japanese() {
    for face in [fude_pdf::Face::Manrope, fude_pdf::Face::Prata] {
        let font = fude_pdf::fonts::Font::load(face).unwrap();
        assert!("日本語東京".chars().all(|ch| font.glyph(ch).is_none()));
    }
}

#[test]
fn japanese_ocr_resources_stay_independent_after_reopening_and_on_multiple_pages() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let input = std::fs::read(root.join("tests/fixtures/scan-150dpi.pdf")).unwrap();
    let options = ExportOptions { entropy: vec![7;32], ..Default::default() };
    let word = |text: &str, y| OcrLayer { language: "jpn".into(), confidence: 90.0, words: vec![OcrWord { text:text.into(), x:50.0, y, w:160.0, h:20.0, confidence:90.0 }] };
    let mut first = Session::open(input, None).unwrap();
    first.apply(Operation::SetOcr { page_id:1, layer:word("日本語",80.0) }).unwrap();
    first.apply(Operation::SetOcr { page_id:2, layer:word("大阪",80.0) }).unwrap();
    let (bytes, _) = first.export(&options).unwrap();
    let mut second = Session::open(bytes, None).unwrap();
    second.apply(Operation::SetOcr { page_id:1, layer:word("東京",140.0) }).unwrap();
    let (bytes, _) = second.export(&options).unwrap();
    let mut third = Session::open(bytes, None).unwrap();
    let text = third.text().unwrap();
    assert!(text[0].contains("日本語") && text[0].contains("東京"), "{}", text[0]);
    assert!(text[1].contains("大阪"), "{}", text[1]);
}
