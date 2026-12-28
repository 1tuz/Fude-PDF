// Runs the WebAssembly engine in Node on the real test files. The same module is what
// the browser worker loads; this proves the wasm build, not the Rust logic (covered by
// `cargo test`).   node --test tests/
import { test } from "node:test";
import assert from "node:assert/strict";
import { mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { createRequire } from "node:module";
import { webcrypto } from "node:crypto";

const web = resolve(dirname(fileURLToPath(import.meta.url)), "..");
const require = createRequire(import.meta.url);
const wasm = require("../src/wasm-node/fude.cjs");
// The Node glue loads `fude_bg.wasm` next to itself on require.
wasm.init();

const fixture = (name) => readFileSync(join(web, "../tests/fixtures", name));
const out = join(web, "test-out");
mkdirSync(out, { recursive: true });
const entropy = () => new Uint8Array(webcrypto.getRandomValues(new Uint8Array(32)));

test("open, rotate, move, undo, redo and export a real file", () => {
  const engine = wasm.Engine.open(fixture("cyrillic-text.pdf"), undefined);
  let state = JSON.parse(engine.view()).view;
  assert.equal(state.pages.length, 6);
  state = JSON.parse(engine.apply(JSON.stringify({ op: "rotatePages", args: { pageIds: [2], degrees: 90 } }))).view.view;
  assert.equal(state.pages[1].rotation, 90);
  state = JSON.parse(engine.apply(JSON.stringify({ op: "movePages", args: { pageIds: [6], before: 1 } }))).view.view;
  assert.equal(state.pages[0].id, 6);
  state = JSON.parse(engine.undo()).view.view;
  assert.equal(state.pages[0].id, 1);
  assert.equal(state.pages[1].rotation, 90, "the move is undone first");
  state = JSON.parse(engine.undo()).view.view;
  assert.equal(state.pages[1].rotation, 0);
  state = JSON.parse(engine.redo()).view.view;
  state = JSON.parse(engine.redo()).view.view;
  assert.equal(state.pages[0].id, 6);
  assert.equal(state.pages[2].rotation, 90);
  const copy = engine.export(JSON.stringify({ now: "2026-12-26T12:00:00+03:00", entropy: Array.from(entropy()) }));
  mkdirSync(out, { recursive: true });
  writeFileSync(join(out, "node-rotate-move.pdf"), copy);
  assert.ok(copy.length > 1000);
  const report = JSON.parse(engine.lastExport());
  assert.ok(report.checks.every((check) => check.ok), JSON.stringify(report));
});

test("text objects are searchable in the exported copy", () => {
  const engine = wasm.Engine.open(fixture("mixed-sizes.pdf"), undefined);
  const layout = JSON.parse(engine.layoutText(JSON.stringify({ text: "Привет из Node", font: "manrope", size: 18 }), 300));
  assert.equal(layout.lines[0].text, "Привет из Node");
  engine.apply(JSON.stringify({ op: "addObjects", args: { pageId: 1, objects: [{ id: 1, kind: "text", text: "Привет из Node", font: "manrope", size: 18, x: 72, y: 100, w: 300, h: 30 }] } }));
  const glyphs = JSON.parse(engine.pageText(1));
  const line = glyphs.filter((glyph) => glyph.font === "Manrope-Regular").map((glyph) => glyph.ch).join("");
  assert.equal(line, "Привет из Node");
  const copy = engine.export(JSON.stringify({ entropy: Array.from(entropy()) }));
  writeFileSync(join(out, "node-text.pdf"), copy);
  const reopened = wasm.Engine.open(copy, undefined);
  assert.ok(JSON.parse(reopened.text()).join("\n").includes("Привет из Node"));
});

test("encrypted files, errors and generators", () => {
  assert.throws(() => wasm.Engine.open(fixture("encrypted-user.pdf"), undefined), /password/);
  assert.throws(() => wasm.Engine.open(fixture("corrupted-garbage.pdf"), undefined), /damaged|notPdf/);
  const engine = wasm.Engine.open(fixture("encrypted-user.pdf"), "secret");
  engine.generate("pageNumbers", JSON.stringify({ position: "bottomCenter", size: 12, color: "#142947", opacity: 100 }), []);
  const state = JSON.parse(engine.view()).view;
  assert.ok(state.objects[1].some((object) => object.kind === "text"));
  const copy = engine.export(JSON.stringify({ entropy: Array.from(entropy()) }));
  writeFileSync(join(out, "node-encrypted-numbered.pdf"), copy);
  assert.throws(() => wasm.Engine.open(copy, undefined), /password/);
  const metrics = JSON.parse(wasm.fontMetrics());
  assert.ok(metrics["Manrope-Regular"].ascent > 0.9);
});

test("flows, sources, images and conversions", () => {
  const engine = wasm.Engine.open(fixture("cyrillic-text.pdf"), undefined);
  const source = JSON.parse(engine.addSource(fixture("mixed-sizes.pdf"), undefined));
  assert.equal(source.pages.length, 5);
  const state = JSON.parse(engine.insertPages(source.source, 1, [1])).view.view;
  assert.equal(state.pages.length, 7);
  const flow = { schema: 1, name: "test", steps: [{ op: "rotateAll", args: { degrees: 90 } }, { op: "pageNumbers", args: { format: "{n} / {total}", pages: { from: 2, to: 4 }, start: 3 } }, { op: "watermark", args: { type: "text", text: "Копия", opacity: 20 } }, { op: "ocr", args: { language: "rus" } }] };
  const run = JSON.parse(engine.runFlow(JSON.stringify(flow)));
  assert.equal(run.done, 3);
  assert.equal(run.error.step, 4);
  assert.equal(run.error.code, "browserStep");
  assert.ok(run.view.view.pages.every((page) => page.rotation === 90));
  // Pages 2–4 are numbered 3, 4, 5 (`{total}` counts the numbered pages); every page carries the watermark.
  const texts = Object.values(run.view.view.objects).flat().map((object) => object.text).filter(Boolean);
  assert.deepEqual(texts.filter((text) => /^\d+ \/ 3$/.test(text)).sort(), ["3 / 3", "4 / 3", "5 / 3"]);
  assert.equal(texts.filter((text) => text === "Копия").length, 7);
  assert.ok(run.view.view.pages.every((page) => page.rotation === 90));
  const docx = engine.toDocx("Города");
  writeFileSync(join(out, "node.docx"), docx);
  assert.ok(docx.length > 1000);
  const xlsx = engine.toXlsx();
  assert.ok(xlsx.length > 1000);
  const listed = JSON.parse(engine.listImages(1));
  assert.ok(Array.isArray(listed.images));
  const scan = wasm.Engine.open(fixture("scan-150dpi.pdf"), undefined);
  const images = JSON.parse(scan.listImages(1));
  assert.ok(images.images.length >= 1, JSON.stringify(images));
  const data = scan.imageBytes(1, 0);
  assert.ok(data.length > 1000);
  const book = new wasm.ImagePdf();
  assert.equal(book.push(data), 1);
  assert.throws(() => book.push(new Uint8Array([1, 2, 3])), /image|Изображение/i);
  const fromImages = book.build("a4", 36);
  const reopened = wasm.Engine.open(fromImages, undefined);
  assert.equal(JSON.parse(reopened.view()).view.pages.length, 1);
});

test("the viewer copy follows structure commands and is rewritten after content edits", () => {
  const engine = wasm.Engine.open(fixture("cyrillic-text.pdf"), undefined);
  let full = JSON.parse(engine.view());
  assert.equal(full.base.dirty, true, "a copy is needed before anything is shown");
  const base = engine.baseBytes();
  writeFileSync(join(out, "node-base.pdf"), base);
  assert.equal(full.render.length, 6);
  full = JSON.parse(engine.view());
  assert.equal(full.base.dirty, false);
  engine.apply(JSON.stringify({ op: "splitPage", args: { pageId: 2, axis: "vertical", at: 0.5 } }));
  full = JSON.parse(engine.view());
  assert.equal(full.base.dirty, false, "structure commands keep the copy valid");
  assert.equal(full.render.length, 7);
  assert.deepEqual(full.render[1].crop.slice(2), [full.view.pages[1].width, full.view.pages[1].height]);
  assert.deepEqual(engine.baseBytes(), base, "the same bytes are reused");
  const scan = wasm.Engine.open(fixture("scan-150dpi.pdf"), undefined);
  const placed = JSON.parse(scan.pageImages(1));
  const whole = placed.find((image) => image.w > 500);
  assert.ok(whole, JSON.stringify(placed));
  const source = scan.addImage(readFileSync(join(web, "tests/data/red-64x48.png")));
  full = JSON.parse(scan.replaceImage(1, whole.xobject, whole.occurrence, source)).view;
  assert.equal(full.base.dirty, true, "the page content changed");
  const copy = scan.export(JSON.stringify({ entropy: Array.from(entropy()) }));
  writeFileSync(join(out, "node-image-replaced.pdf"), copy);
  assert.notDeepEqual(scan.baseBytes(), base);
  const reopened = wasm.Engine.open(copy, undefined);
  const after = JSON.parse(reopened.pageImages(1)).find((image) => image.occurrence === whole.occurrence);
  assert.notEqual(after.xobject, whole.xobject);
});

test("import Word, edit text, annotate, save and export text back to Word", () => {
  const text = new TextEncoder().encode("# Пример\nИсходный текст");
  const source = wasm.Engine.open(wasm.documentToPdf(text, "md"));
  const doc = wasm.Engine.open(wasm.documentToPdf(source.toDocx("Example"), "docx"));
  assert.match(JSON.parse(doc.text())[0], /Исходный текст/);
  const region = { x: 45, y: 40, w: 490, h: 110 };
  const replacement = { ...region, kind: "text", id: 0, text: "Исправлено", font: "manrope", size: 14 };
  doc.apply(JSON.stringify({op:"replaceText",args:{pageId:1,edits:[{region,replacement,continuation:[]}]}}));
  doc.apply(JSON.stringify({op:"addObjects",args:{pageId:1,objects:[
    {kind:"note",id:0,text:"Проверить",x:20,y:60,w:20,h:20}
  ]}}));
  const copy = wasm.Engine.open(doc.export(JSON.stringify({entropy:Array.from(entropy())})));
  assert.match(JSON.parse(copy.text())[0], /Исправлено/);
  assert.doesNotMatch(JSON.parse(copy.text())[0], /Исходный/);
  assert.ok(JSON.parse(copy.view()).view.objects[1].some(o=>o.kind==="note" && o.text==="Проверить"));
  const word = wasm.Engine.open(wasm.documentToPdf(copy.toDocx("Edit"), "docx"));
  assert.match(JSON.parse(word.text())[0], /Исправлено/);
});

test("plain text paginates and malformed input fails", () => {
  const data = new TextEncoder().encode("Строка\r\n".repeat(90) + "Конец");
  const pages = JSON.parse(wasm.Engine.open(wasm.documentToPdf(data, "txt")).text());
  assert.ok(pages.length > 1);
  assert.match(pages.at(-1), /Конец/);
  assert.throws(() => wasm.documentToPdf(data, "docx"), /badDocument/);
  assert.throws(() => wasm.documentToPdf(Uint8Array.of(255), "txt"), /encoding/);
});
