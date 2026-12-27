#!/usr/bin/env python3
"""Independent check of the files the Rust integration tests wrote.

Reads `target/fude-artifacts/` with tools that share no code with Fude PDF: qpdf,
pdftotext, pdfinfo, pdffonts, pdftoppm (poppler) and pikepdf (qpdf bindings).
Run `cargo test -p fude-pdf --test fixtures` first.

    python3 -I tests/verify_artifacts.py
"""
from __future__ import annotations

import re
import subprocess
import sys
from pathlib import Path

import pikepdf

ROOT = Path(__file__).resolve().parent.parent
ARTIFACTS = ROOT / "target" / "fude-artifacts"
FIXTURES = ROOT / "tests" / "fixtures"


failures: list[str] = []
passed = 0


def tool(name: str, *args: str) -> subprocess.CompletedProcess:
    return subprocess.run([name, *args], capture_output=True, text=True)


def check(condition: bool, label: str, detail: str = "") -> None:
    global passed
    if condition:
        passed += 1
    else:
        failures.append(f"{label}: {detail}")


def text_of(path: Path, password: str | None = None) -> str:
    args = ["-layout"]
    if password:
        args += ["-upw", password]
    result = tool("pdftotext", *args, str(path), "-")
    if result.returncode:
        raise RuntimeError(f"pdftotext {path.name}: exit {result.returncode}: {result.stderr.strip()}")
    return result.stdout


def qpdf_check(path: Path, password: str | None = None) -> subprocess.CompletedProcess:
    args = ["--check"]
    if password:
        args += [f"--password={password}"]
    return tool("qpdf", *args, str(path))


def page_texts(path: Path, password: str | None = None) -> list[str]:
    return text_of(path, password).split("\f")


def info(path: Path) -> dict[str, str]:
    result = tool("pdfinfo", str(path))
    if result.returncode:
        raise RuntimeError(f"pdfinfo {path.name}: exit {result.returncode}: {result.stderr.strip()}")
    out = result.stdout
    return dict(line.split(":", 1) for line in out.splitlines() if ":" in line)


def main() -> int:
    if not ARTIFACTS.exists():
        print("no artifacts: run the integration tests first")
        return 2
    artifacts = sorted(ARTIFACTS.glob("*.pdf"))
    print(f"{len(artifacts)} files in {ARTIFACTS}")

    # 1. Every file is structurally valid for qpdf.
    passwords = {"still-encrypted.pdf": "secret", "unchanged-encrypted-user.pdf": "secret", "rekeyed.pdf": "new-pass"}
    source_warning = "kid 1 (from 0) Resources is missing or invalid; repairing"
    for path in artifacts:
        result = qpdf_check(path, passwords.get(path.name))
        output = result.stdout + result.stderr
        # This warning is present in the input fixture as well as the unchanged copy.
        expected_warning = False
        if path.name == "unchanged-AcroFormsRotation.pdf" and result.returncode == 3:
            original_check = qpdf_check(FIXTURES / "AcroFormsRotation.pdf")
            lines = [line for line in result.stderr.splitlines() if line.startswith("WARNING:")]
            expected_warning = (original_check.returncode == 3 and source_warning in original_check.stderr
                                and len(lines) == 1 and source_warning in lines[0])
        check(result.returncode == 0 or expected_warning, f"qpdf --check {path.name}", f"exit {result.returncode}: {output.strip()}")
        if expected_warning:
            print(f"  WARN {path.name}: source fixture also has invalid resources")

    # 2. Copies exported without edits keep the text and page count poppler sees.
    for original in sorted(FIXTURES.glob("*.pdf")):
        if original.name.startswith(("corrupted", "adobe")):
            continue
        copy = ARTIFACTS / f"unchanged-{original.name}"
        if not copy.exists():
            continue
        password = "secret" if original.name == "encrypted-user.pdf" else None
        before = page_texts(original) if password is None else page_texts(original, password)
        after = page_texts(copy, password)
        check(len(before) == len(after), f"{copy.name} pages", f"{len(before)} vs {len(after)}")
        for index, (a, b) in enumerate(zip(before, after)):
            if original.name == "Annotations.pdf":
                # FreeText annotations become page text: poppler only reads page content.
                continue
            check(a.split() == b.split(), f"{copy.name} page {index + 1} text", f"{a[:80]!r} vs {b[:80]!r}")

    # 3. Rotation, order, undo/redo.
    def words(page: str) -> list[str]:
        return sorted(page.split())

    moved = ARTIFACTS / "rotate-move.pdf"
    original = page_texts(FIXTURES / "cyrillic-text.pdf")
    reordered = page_texts(moved)
    check([words(page) for page in reordered] == [words(original[i]) for i in [5, 0, 1, 2, 3, 4, 6]], "rotate-move order")
    sizes = tool("pdfinfo", "-f", "1", "-l", "6", str(moved)).stdout
    rotations = re.findall(r"Page\s+(\d+) rot:\s+(\d+)", sizes)
    check(rotations[:6] == [("1", "0"), ("2", "0"), ("3", "90"), ("4", "0"), ("5", "0"), ("6", "0")], "rotate: only page 3 is turned", sizes)
    with pikepdf.open(moved) as pdf:
        check(int(pdf.pages[2].get("/Rotate", 0)) == 90, "page 3 /Rotate 90")
    check(words(page_texts(ARTIFACTS / "rotate-move-undone.pdf")[0]) == words(original[0]), "undo restores the first page")
    check(words(page_texts(ARTIFACTS / "rotate-move-redone.pdf")[0]) == words(original[5]), "redo moves the page again")

    # 4. Text objects are real text with embedded fonts; signatures are vectors.
    signed = ARTIFACTS / "text-signatures.pdf"
    text = text_of(signed)
    check("Привет, Fude PDF!" in text, "typed text is extractable", text[:300])
    check("Антон Ковалёв" in text, "typed signature is extractable", text[:300])
    with pikepdf.open(signed) as pdf:
        fonts = pdf.pages[0].Resources.Font
        names = [str(key) for key in fonts.keys()]
        check(any("FudeManropeRegular" == name.lstrip("/") for name in names), "our font is registered", str(names))
        for key in fonts.keys():
            font = fonts[key]
            descendants = font.get("/DescendantFonts", None)
            target = descendants[0] if descendants is not None else font
            descriptor = target.get("/FontDescriptor")
            if str(font.get("/BaseFont", "")).startswith("/Fude") or "Fude" in str(key):
                embedded = descriptor is not None and any(k in descriptor for k in ("/FontFile", "/FontFile2", "/FontFile3"))
                check(embedded, f"font {key} embedded", str(descriptor))
                check("/ToUnicode" in font, f"font {key} has ToUnicode")
                file = descriptor.get("/FontFile2")
                check(file is not None and int(file.stream_dict.get("/Length1", 0)) == len(file.read_bytes()), "font program length matches Length1")
    with pikepdf.open(signed) as pdf:
        page = pdf.pages[0]
        annots = [str(a.Subtype) for a in page.get("/Annots", [])]
        check(annots == ["/Highlight"], "highlight stays an annotation", str(annots))
        content = b"".join(s.read_bytes() for s in (page.Contents if isinstance(page.Contents, pikepdf.Array) else [page.Contents]))
        check(b"Fude PDF layer" in content, "layer present")
        # The drawn signature is a stroked path with quadratic curves inside its frame.
        check(content.count(b" c\n") >= 2 and b" l S" in content, "handwriting is vector curves")
    flat = ARTIFACTS / "text-signatures-flat.pdf"
    with pikepdf.open(flat) as pdf:
        page = pdf.pages[0]
        check(len(page.get("/Annots", [])) == 0, "flattened page has no annotations")
        content = b"".join(s.read_bytes() for s in page.Contents)
        check(b"/GSMul gs" in content, "flattened highlight multiplies", content[-300:])
        states = page.Resources.ExtGState
        check(str(states["/GSMul"].get("/BM")) == "/Multiply", "multiply blend mode in resources")
    # The rendered page has non-white pixels where the signature frame is (y 600..660 pt).
    png = ARTIFACTS / "render-signature.png"
    png.unlink(missing_ok=True)
    render = tool("pdftoppm", "-f", "1", "-l", "1", "-r", "72", "-png", "-singlefile", str(signed), str(png.with_suffix("")))
    check(render.returncode == 0 and png.exists(), "signature render generated", f"exit {render.returncode}: {render.stderr.strip()}")
    if render.returncode == 0 and png.exists():
        from PIL import Image
        image = Image.open(png).convert("L")
        w, h = image.size
        # PIL counts from the top; the drawn signature sits at y 600..660 pt from the top.
        box = image.crop((70, 595, 260, 665))
        dark = sum(1 for pixel in box.get_flattened_data() if pixel < 140)
        check(dark > 150, "signature is drawn on the rendered page", f"{dark} dark pixels")
        png.unlink()

    # 5. Signatures keep their place on a rotated page.
    with pikepdf.open(ARTIFACTS / "signature-rotated.pdf") as pdf:
        page = pdf.pages[1]
        check(int(page.get("/Rotate", 0)) == 270, "page rotation", str(page.get("/Rotate")))

    # 6. Protection.
    for name, password, expected in [("still-encrypted.pdf", "secret", True), ("unencrypted.pdf", None, False), ("rekeyed.pdf", "new-pass", True), ("owner-restrictions-kept.pdf", "", True)]:
        path = ARTIFACTS / name
        encryption = tool("qpdf", "--show-encryption", *( [f"--password={password}"] if password else [] ), str(path)).stdout
        is_encrypted = "invalid password" not in encryption and ("R=6" in encryption or "R=5" in encryption or "R=4" in encryption or "user password" in encryption)
        header = tool("qpdf", "--show-encryption", str(path)).stdout
        waits = "invalid password" in header or "password" in header.lower() and "no password" not in header.lower()
        if expected:
            check(is_encrypted or waits, f"{name} is encrypted", encryption)
        else:
            check("File is not encrypted" in header, f"{name} is not encrypted", header)
        if password and is_encrypted:
            check(text_of(path, password).strip() != "", f"{name} opens with the password")
    restrictions = tool("qpdf", "--show-encryption", "--password=", str(ARTIFACTS / "owner-restrictions-kept.pdf")).stdout
    check("print high resolution: not allowed" in restrictions and "modify anything: not allowed" in restrictions, "restrictions kept", restrictions)

    # 7. Redaction: the text is gone for poppler too, and no stream carries it.
    redacted = ARTIFACTS / "redacted.pdf"
    original_first = page_texts(FIXTURES / "cyrillic-text.pdf")[0]
    after_first = page_texts(redacted)[0]
    original_lines = [line for line in original_first.splitlines() if line.strip()]
    after_lines = [line for line in after_first.splitlines() if line.strip()]
    removed = [line for line in original_lines if line.strip() not in " ".join(after_lines)]
    check(len(removed) >= 1, "a line was redacted", f"{original_lines[:3]} → {after_lines[:3]}")
    check(len(after_lines) == len(original_lines) - len(removed), "other lines stay", f"{len(original_lines)} → {len(after_lines)}")
    with pikepdf.open(redacted) as pdf:
        page = pdf.pages[0]
        streams = page.Contents if isinstance(page.Contents, pikepdf.Array) else [page.Contents]
        data = b"".join(bytes(s.read_bytes()) for s in streams)
        for line in removed:
            for word in line.split():
                if len(word) >= 4:
                    check(word.encode("utf-8") not in data and word.encode("utf-16-be") not in data, f"redacted word not in streams: {word}")

    # 8. Merge, split, duplicate: 10 pages, the halves are A4/2.
    merged = ARTIFACTS / "merged-split-duplicated.pdf"
    details = tool("pdfinfo", "-f", "1", "-l", "10", str(merged)).stdout
    check(re.search(r"Pages:\s+10", details) is not None, "merged page count", details)
    sizes = dict(re.findall(r"Page\s+(\d+) size:\s+([\d.]+ x [\d.]+)", details))
    check(sizes.get("1", "").startswith("841.89 x 1190.55") and sizes.get("3", "").startswith("297.638 x 841.89") and sizes.get("4", "").startswith("297.638 x 841.89"), "A3 inserted, A4 split in halves", str(sizes))
    with pikepdf.open(merged) as pdf:
        check(len(pdf.pages) == 10, "pikepdf sees 10 pages")

    # 9. Forms: values round-trip through pikepdf, flattening leaves no fields.
    with pikepdf.open(ARTIFACTS / "form-filled.pdf") as pdf:
        values = {}
        for field in pdf.Root.AcroForm.Fields:
            if field.get("/FT") == "/Tx":
                values[str(field.get("/T"))] = str(field.get("/V", ""))
        check("Ковалёв Антон" in values.values(), "field value stored as text", str(values))
    with pikepdf.open(ARTIFACTS / "form-flattened.pdf") as pdf:
        acro = pdf.Root.get("/AcroForm")
        check(acro is None or len(acro.get("/Fields", [])) == 0, "flattened form has no fields")
    with pikepdf.open(ARTIFACTS / "fields-bookmarks-metadata.pdf") as pdf:
        names = [str(f.get("/T")) for f in pdf.Root.AcroForm.Fields]
        check("ФИО" in names and "Согласен" in names, "new fields present", str(names))
        outlines = pdf.Root.get("/Outlines")
        titles = []

        def walk(item, depth=0):
            while item is not None and depth < 8:
                titles.append((depth, str(item.get("/Title", ""))))
                walk(item.get("/First"), depth + 1)
                item = item.get("/Next")

        if outlines is not None:
            walk(outlines.get("/First"))
        check(titles == [(0, "Начало"), (1, "Глава 1")], "bookmarks", str(titles))
        check(str(pdf.docinfo.get("/Title")) == "Путеводитель по Японии", "title", str(pdf.docinfo.get("/Title")))

    # 10. OCR text is invisible for poppler but searchable.
    ocr = text_of(ARTIFACTS / "scan-with-ocr.pdf")
    check("Путеводитель по Японии" in ocr, "OCR layer searchable", ocr[:200])
    check(text_of(ARTIFACTS / "scan-ocr-removed.pdf").strip() == "Видимый текст", "OCR removed, visible text preserved")
    with pikepdf.open(ARTIFACTS / "scan-with-ocr.pdf") as pdf:
        page = pdf.pages[0]
        content = b"".join(s.read_bytes() for s in page.Contents)
        check(b"3 Tr" in content, "OCR text uses render mode 3")

    # 11. PDF/A declares itself; compression shrinks the scan and keeps the pages.
    with pikepdf.open(ARTIFACTS / "pdfa.pdf") as pdf:
        intents = pdf.Root.get("/OutputIntents")
        check(intents is not None and str(intents[0].get("/S")) == "/GTS_PDFA1", "PDF/A output intent")
        xmp = bytes(pdf.Root.Metadata.read_bytes())
        check(b"pdfaid:part>2<" in xmp and b"pdfaid:conformance>B<" in xmp, "PDF/A-2B XMP", xmp[:200])
    pdfa_check = qpdf_check(ARTIFACTS / "pdfa.pdf")
    check(pdfa_check.returncode == 0 and "WARNING" not in pdfa_check.stdout + pdfa_check.stderr, "PDF/A copy has no qpdf warnings", pdfa_check.stderr)
    compressed = ARTIFACTS / "scan-compressed.pdf"
    check(compressed.stat().st_size < (FIXTURES / "scan-150dpi.pdf").stat().st_size * 3 // 4, "scan compressed", str(compressed.stat().st_size))
    check(re.search(r"Pages:\s+6\b", tool("pdfinfo", str(compressed)).stdout) is not None, "compressed scan keeps 6 pages")

    # 12. Text replacement and compare artifacts are readable.
    replaced = text_of(ARTIFACTS / "text-replaced.pdf")
    check("Заголовок заменён" in replaced, "replacement text present")
    check(tool("qpdf", "--check", str(ARTIFACTS / "compare-changed.pdf")).returncode == 0, "compare artifact valid")

    # 14. The copy for the viewer has the structure of the editor; a replaced image fills its place.
    base = ARTIFACTS / "viewer-base.pdf"
    check(re.search(r"Pages:\s+8\b", tool("pdfinfo", str(base)).stdout) is not None, "viewer base has 8 pages")
    sizes = tool("pdfinfo", "-f", "2", "-l", "3", str(base)).stdout
    check(len(re.findall(r"Page\s+[23] size:\s+[\d.]+ x [\d.]+", sizes)) == 2, "split halves are listed", sizes)
    replaced = tool("pdfimages", "-f", "1", "-l", "1", "-list", str(ARTIFACTS / "image-replaced.pdf")).stdout.splitlines()
    check(any("64" in line and "48" in line for line in replaced[2:]), "page 1 draws the 64x48 image", "\n".join(replaced))
    check(len([line for line in replaced[2:] if line.split()[2:3] == ["image"]]) == 1, "no second image left on page 1", "\n".join(replaced))
    check(text_of(ARTIFACTS / "base-then-export.pdf").find("Только для модели") >= 0, "objects survive a viewer copy")

    # 13. The same commands give byte-identical files.
    check((ARTIFACTS / "replay-a.pdf").read_bytes() == (ARTIFACTS / "replay-b.pdf").read_bytes(), "deterministic export")

    print(f"\n{passed} checks passed, {len(failures)} failed")
    for failure in failures:
        print("  FAIL", failure)
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main())
