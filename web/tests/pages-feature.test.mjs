import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { createRequire } from "node:module";
import { webcrypto } from "node:crypto";
const require = createRequire(import.meta.url);
const wasm = require("../src/wasm-node/fude.cjs");
wasm.init();
const fixture = new URL("../../tests/fixtures/cyrillic-text.pdf", import.meta.url);
const options = () => JSON.stringify({ entropy: Array.from(webcrypto.getRandomValues(new Uint8Array(32))) });
const command = (engine, op, args) => JSON.parse(engine.apply(JSON.stringify({ op, args })));

test("page split, metadata and generated flow survive export", () => {
  const engine = wasm.Engine.open(readFileSync(fixture));
  command(engine, "setMetadata", { metadata: { title: "Тест", author: "Автор" } });
  command(engine, "setBookmarks", { items: [{ title: "Раздел", pageId: 2, level: 0 }] });
  command(engine, "splitPage", { pageId: 1, axis: "vertical", at: 0.5 });
  const pages = JSON.parse(engine.view()).view.pages;
  assert.equal(pages.length, 7);
  engine.generate("pageNumbers", JSON.stringify({ format: "{n} / {total}" }), [pages[0].id]);
  const flow = { schema: 1, name: "Проверка", steps: [{ op: "rotateAll", args: { degrees: 90 } }, { op: "watermark", args: { type: "text", text: "Копия" } }] };
  const result = JSON.parse(engine.runFlow(JSON.stringify(flow)));
  assert.equal(result.done, 2);
  assert.equal(result.error, null);
  const reopened = wasm.Engine.open(engine.export(options()));
  const snapshot = JSON.parse(reopened.view());
  const state = snapshot.view;
  assert.equal(state.pages.length, 7);
  assert.equal(state.metadata.title, "Тест");
  assert.equal(snapshot.outline[0].title, "Раздел");
});

test("password protection and removal require the known password", () => {
  const engine = wasm.Engine.open(readFileSync(fixture));
  command(engine, "setSecurity", { security: { user: "user", owner: "owner" } });
  const protectedCopy = engine.export(options());
  assert.throws(() => wasm.Engine.open(protectedCopy));
  const opened = wasm.Engine.open(protectedCopy, "user");
  command(opened, "setSecurity", { security: { user: null, owner: null } });
  assert.doesNotThrow(() => wasm.Engine.open(opened.export(options())));
});
