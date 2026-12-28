# Fude PDF

[Open the editor](https://1tuz.github.io/Fude-PDF/) · [Desktop downloads](https://github.com/1tuz/Fude-PDF/releases/latest) · [MIT license](LICENSE)

Fude PDF edits documents on your device. Open a file in your browser or try the included Japan travel guide. You can edit text, move pages, fill forms, annotate a document and save a separate PDF without creating an account.

The interface is available in **English, Russian and Japanese**. Choose the interface language in Settings. OCR uses local Tesseract models for all three languages. The desktop apps bundle the editor and its language data.

## Downloads

| Platform | Package |
| --- | --- |
| Windows x64 | [MSI installer](https://1tuz.github.io/Fude-PDF/downloads/FudePDF-Windows-x64.msi) |
| macOS on Apple silicon | [DMG disk image](https://1tuz.github.io/Fude-PDF/downloads/FudePDF-macOS-arm64.dmg) |
| Linux x86-64 on Debian or Ubuntu | [Debian package](https://1tuz.github.io/Fude-PDF/downloads/FudePDF-Linux-amd64.deb) |

Verify files against [SHA-256 checksums](https://1tuz.github.io/Fude-PDF/downloads/SHA256SUMS). Desktop bundles are built with [Pake](https://github.com/tw93/Pake). The macOS app is ad hoc signed and has not been notarized by Apple. The Windows installer has no publisher certificate.

## Working with documents

Use **Open file** or drop a DOCX, ODT, UTF-8 TXT or Markdown file into the editor. Fude creates an A4 PDF on your device. Edit its text and save the PDF to keep your notes and highlights. The source file stays unchanged. Export to Word creates a new DOCX from the PDF text and does not preserve annotations.

Import reflows paragraphs, reads embedded PNG and JPEG images and recognizes Markdown headings. Check tables, fonts, page breaks and image placement before sharing. Other Markdown syntax stays visible. Headers, footers, Word comments and exact Office formatting are not imported.

- Search text, change paragraphs, replace images and add links or bookmarks.
- Reorder, rotate, split or merge pages. Apply page numbers and watermarks or run saved operations on a batch of files.
- Draw a signature, type a name or import an image. A graphic signature does not provide certificate-based signing.
- Create and fill AcroForm fields. Compare extracted text and rendered page previews.
- Convert photos and scans to searchable PDFs. Export images, editable DOCX text or simple tables in XLSX.

A Rust engine handles PDF content, commands and undo history. It runs in a WebAssembly worker. PDF.js renders the pages. The standard PDF export preserves text and vector content. The browser caches the editor, fonts and OCR models after the first visit. Offline access depends on the browser retaining that cache.

Documents are processed locally. The browser requests application files and the example from the site. Recent files, recovery copies and saved signatures are optional. Anyone using the same browser profile may be able to access saved data. Recovery copies can contain text from before a redaction.

## Limits

Review exported files before sharing. Redaction targets supported page content and cannot guarantee removal of information from attachments, metadata or other locations. Some images and forms cannot be safely rewritten. Visual comparison uses reduced-size previews of up to 30 page pairs. Complex layouts may need correction after Office export. PDF/A-2a export is disabled because conformance cannot be verified. Some engine messages remain in Russian. Japanese OCR supports searchable text. The built-in fonts for visible text editing have limited glyph coverage.

## Build from source

Use Node.js 24 or newer, stable Rust with the wasm32-unknown-unknown target and wasm-bindgen-cli 0.2.131. Put wasm-bindgen on PATH or set WASM_BINDGEN to its executable. The first build fetches missing OCR data. Generated files go to web/dist.

```sh
rustup target add wasm32-unknown-unknown
cargo install wasm-bindgen-cli --version 0.2.131 --locked
cd web
npm ci
npm run build
npm run preview
```

Open [the local server](http://127.0.0.1:4173/). Serving over HTTP is required for workers and WebAssembly. Use npm run dev for development.

## Tests

The fixture script downloads missing third-party test PDFs from their upstream sources and verifies their checksums. Their respective licenses apply. Tests using Poppler and qpdf expect those utilities on PATH. The independent Python checks use pikepdf, Pillow and ReportLab.

```sh
python3 tests/fetch-fixtures.py
cargo test --workspace --locked
python3 tests/verify_artifacts.py
python3 tests/roundtrip_signatures.py
python3 tests/redaction.py
python3 tests/office.py
cd web
npm run check
npm test
node --expose-gc scripts/benchmark-ocr-wasm.mjs
```

For browser checks on macOS, compile the WebKit harness in web with `swiftc scripts/webkit-check.swift -o .webkit-check`. Run `python3 scripts/check-offline.py` or start the development server and run `./.webkit-check 1440 5173` and `./.webkit-check 390 5173`.

## Release process

Build web/dist, then zip its contents as FudePDF-web.zip at the root of the archive. Attach the archive to a versioned GitHub release. The desktop workflow runs Pake on Windows and Linux. Select both platforms and enable the attach option to upload both installers to the release. For macOS, run the following command on Apple silicon from web and use the resulting disk image.

```sh
npx --yes pake-cli@3.23.0 ./dist --name FudePDF --title "Fude PDF" --app-version 1.1.0 --identifier io.github.1tuz.fudepdf --width 1360 --height 900 --icon ./dist/fude.png --targets dmg --json
```

Publish the packages using the names in the download table and attach SHA256SUMS. The Pages workflow verifies the checksums and deploys the editor and installers together.

Third-party notices are included in the web build under licenses, fonts, pdfjs and ocr. Pake is distributed by its authors under GPLv3 with the Pake Output Exception.
