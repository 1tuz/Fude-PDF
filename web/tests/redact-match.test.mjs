import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { createRequire } from "node:module";
import { webcrypto } from "node:crypto";
import { findRedactionMatches } from "../src/features/redact-match.ts";

const glyph = (ch, x, bottom = 10, hidden = false) => ({ ch, x, right: x + 5, top: bottom - 8, bottom, size: 10, hidden, bold: false, italic: false, font: "test" });
test("literal matches return individual bounds, case rules and OCR matches", () => {
  const glyphs = [..."Ab Ab"].map((ch, index) => glyph(ch, index * 6));
  glyphs.push(...[..."ab"].map((ch, index) => glyph(ch, index * 6, 30, true)));
  assert.deepEqual(findRedactionMatches(glyphs, "ab", false).map((match) => match.rect), [
    { x: 0, y: 2, w: 11, h: 8 }, { x: 18, y: 2, w: 11, h: 8 }, { x: 0, y: 22, w: 11, h: 8 },
  ]);
  assert.equal(findRedactionMatches(glyphs, "ab", true).length, 1);
  assert.equal(findRedactionMatches(glyphs, "  ", false).length, 0);
});
test("search does not join separate columns or separate lines", () => {
  assert.equal(findRedactionMatches([glyph("a", 0), glyph("b", 50)], "a b", false).length, 0);
  assert.equal(findRedactionMatches([glyph("a", 0), glyph("b", 6, 30)], "ab", false).length, 0);
});

test("redaction of one marked occurrence survives export and keeps the others", () => {
  const require = createRequire(import.meta.url);
  const wasm = require("../src/wasm-node/fude.cjs");
  wasm.init();
  const engine = wasm.Engine.open(readFileSync(new URL("../../tests/fixtures/cyrillic-text.pdf", import.meta.url)));
  const page = JSON.parse(engine.view()).view.pages[0].id;
  const glyphs = JSON.parse(engine.pageText(page));
  const matches = findRedactionMatches(glyphs, "город", false);
  assert.ok(matches.length >= 2, `expected repeated words, found ${matches.length}`);
  const selected = matches[0].rect;
  engine.apply(JSON.stringify({ op: "redact", args: { regions: [{ pageId: page, rects: [selected] }] } }));
  const bytes = engine.export(JSON.stringify({ entropy: [...webcrypto.getRandomValues(new Uint8Array(32))] }));
  const reopened = wasm.Engine.open(bytes);
  const remaining = findRedactionMatches(JSON.parse(reopened.pageText(page)), "город", false);
  assert.equal(remaining.length, matches.length - 1);
  assert.ok(remaining.every(({ rect }) => rect.x >= selected.x + selected.w || rect.x + rect.w <= selected.x || rect.y >= selected.y + selected.h || rect.y + rect.h <= selected.y));
});

test("a manually drawn region removes text in an exported PDF", () => {
  const require = createRequire(import.meta.url);
  const wasm = require("../src/wasm-node/fude.cjs");
  wasm.init();
  const engine = wasm.Engine.open(readFileSync(new URL("../../tests/fixtures/cyrillic-text.pdf", import.meta.url)));
  const page = JSON.parse(engine.view()).view.pages[0].id;
  const before = JSON.parse(engine.pageText(page));
  const line = before.filter((g) => Math.abs(g.bottom - before[0].bottom) < 1).sort((a, b) => a.x - b.x);
  const firstWord = line.slice(0, 6);
  assert.equal(firstWord.map((g) => g.ch).join(""), "Города");
  const x = Math.min(...firstWord.map((g) => g.x)) - 0.1;
  const y = Math.min(...firstWord.map((g) => g.top)) - 0.1;
  const rect = { x, y, w: Math.max(...firstWord.map((g) => g.right)) - x + 0.1, h: Math.max(...firstWord.map((g) => g.bottom)) - y + 0.1 };
  engine.apply(JSON.stringify({ op: "redact", args: { regions: [{ pageId: page, rects: [rect] }] } }));
  const bytes = engine.export(JSON.stringify({ entropy: [...webcrypto.getRandomValues(new Uint8Array(32))] }));
  const reopened = wasm.Engine.open(bytes);
  const after = JSON.parse(reopened.pageText(page));
  assert.ok(after.every((g) => g.x >= rect.x + rect.w || g.right <= rect.x || g.top >= rect.y + rect.h || g.bottom <= rect.y));
  assert.ok(JSON.parse(reopened.text())[0].includes("России: очерк первый"));
});

test("redaction marks survive export, and undo removes marks before restoring text", async () => {
  const require = createRequire(import.meta.url);
  const wasm = require("../src/wasm-node/fude.cjs");
  wasm.init();
  const pdfjs = await import("pdfjs-dist/legacy/build/pdf.mjs");
  const entropy = () => [...webcrypto.getRandomValues(new Uint8Array(32))];
  const fixture = readFileSync(new URL("../../tests/fixtures/cyrillic-text.pdf", import.meta.url));
  async function markColors(engine, pageIndex) {
    const task = pdfjs.getDocument({ data: new Uint8Array(engine.export(JSON.stringify({ entropy: entropy() }))), useSystemFonts: true });
    const pdf = await task.promise;
    try {
      const operators = await (await pdf.getPage(pageIndex + 1)).getOperatorList();
      const colors = [];
      let annotation = false;
      for (let i = 0; i < operators.fnArray.length; i++) {
        if (operators.fnArray[i] === pdfjs.OPS.beginAnnotation) annotation = true;
        if (operators.fnArray[i] === pdfjs.OPS.endAnnotation) annotation = false;
        if (annotation && operators.fnArray[i] === pdfjs.OPS.setFillRGBColor) colors.push(operators.argsArray[i][0]);
      }
      return colors;
    } finally { await task.destroy(); }
  }
  for (const fill of ["#000000", "#ffffff", null]) {
    const engine = wasm.Engine.open(fixture);
    const pages = JSON.parse(engine.view()).view.pages.slice(0, 2);
    const selected = pages.map((page) => {
      const glyphs = JSON.parse(engine.pageText(page.id));
      const glyph = glyphs[0];
      return { pageId: page.id, rects: [{ x: glyph.x, y: glyph.top, w: glyph.right - glyph.x, h: glyph.bottom - glyph.top }] };
    });
    const count = (page) => JSON.parse(engine.pageText(page.id)).length;
    const original = pages.map(count);
    engine.apply(JSON.stringify({ op: "redact", args: { regions: selected } }));
    const redacted = pages.map(count);
    assert.ok(redacted.every((n, i) => n < original[i]));
    if (fill) for (const region of selected) engine.apply(JSON.stringify({ op: "addObjects", args: { pageId: region.pageId, objects: region.rects.map((rect) => ({ id: 0, kind: "square", ...rect, fill, stroke: "none", strokeWidth: 0, opacity: 100, angle: 0 })) } }));
    for (let i = 0; i < pages.length; i++) assert.equal((await markColors(engine, i)).includes(fill), !!fill);
    if (fill) {
      engine.undo();
      assert.deepEqual(pages.map(count), redacted, "undoing the last mark leaves both pages redacted");
      engine.undo();
      assert.deepEqual(pages.map(count), redacted, "undoing all marks leaves both pages redacted");
    }
    engine.undo();
    assert.deepEqual(pages.map(count), original, "undoing redaction restores the original text");
    for (let i = 0; i < pages.length; i++) assert.equal((await markColors(engine, i)).includes("#000000") || (await markColors(engine, i)).includes("#ffffff"), false, "restored text has no redaction mark");
    engine.redo();
    assert.deepEqual(pages.map(count), redacted);
    if (fill) { engine.redo(); engine.redo(); }
    for (let i = 0; i < pages.length; i++) assert.equal((await markColors(engine, i)).includes(fill), !!fill);
  }
});
