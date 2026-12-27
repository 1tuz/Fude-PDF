// Copies third-party resources that must come from this origin (never from a CDN):
// the PDF.js CMaps, standard fonts and wasm decoders, the Tesseract worker and core,
// and the OCR language data. Run before `vite` (dev and build); it only downloads what
// is missing.     node ./scripts/copy-assets.mjs
import { copyFileSync, existsSync, mkdirSync, readdirSync, statSync } from "node:fs";
import { join, resolve } from "node:path";
import { dirname } from "node:path";
import { fileURLToPath } from "node:url";
import { gunzipSync } from "node:zlib";

const web = resolve(dirname(fileURLToPath(import.meta.url)), "..");
const modules = join(web, "node_modules");
const publicDir = join(web, "public");

function copyTree(from, to) {
  mkdirSync(to, { recursive: true });
  for (const name of readdirSync(from)) {
    const source = join(from, name);
    const target = join(to, name);
    if (statSync(source).isDirectory()) copyTree(source, target);
    else if (!existsSync(target)) copyFileSync(source, target);
  }
}

function copyFile(from, to) {
  mkdirSync(dirname(to), { recursive: true });
  if (!existsSync(to)) copyFileSync(from, to);
}

// PDF.js: CMaps for CJK documents, the 14 standard fonts, wasm decoders (JPEG 2000, JBIG2, ICC).
for (const folder of ["cmaps", "standard_fonts", "wasm"]) {
  copyTree(join(modules, "pdfjs-dist", folder), join(publicDir, "pdfjs", folder));
}
copyFile(join(modules, "pdfjs-dist/LICENSE"), join(publicDir, "pdfjs", "LICENSE"));

copyFile(join(modules, "tesseract.js/LICENSE.md"), join(publicDir, "licenses/tesseract.js-LICENSE.md"));

// Tesseract: the worker script and every core variant it may choose by CPU features.
copyFile(join(modules, "tesseract.js/dist/worker.min.js"), join(publicDir, "ocr", "worker.min.js"));
for (const name of readdirSync(join(modules, "tesseract.js-core"))) {
  if (/^tesseract-core-.*lstm\.wasm(\.js)?$/.test(name) || name === "LICENSE") {
    copyFile(join(modules, "tesseract.js-core", name), join(publicDir, "ocr", name));
  }
}

// Language data (integer LSTM models of Tesseract 4): downloaded once from the npm
// package, served from this origin afterwards and cached by the service worker.
const LANGUAGES = { rus: "rus", eng: "eng", jpn: "jpn" };
for (const [code, pkg] of Object.entries(LANGUAGES)) {
  const target = join(publicDir, "tessdata", `${code}.traineddata`);
  if (existsSync(target)) continue;
  const url = `https://cdn.jsdelivr.net/npm/@tesseract.js-data/${pkg}/4.0.0_best_int/${pkg}.traineddata.gz`;
  process.stdout.write(`downloading ${url} … `);
  const response = await fetch(url);
  if (!response.ok) throw new Error(`${response.status} ${response.statusText}`);
  const bytes = gunzipSync(Buffer.from(await response.arrayBuffer()));
  mkdirSync(dirname(target), { recursive: true });
  (await import("node:fs")).writeFileSync(target, bytes);
  process.stdout.write(`${(bytes.length / 1_048_576).toFixed(1)} MB\n`);
}
console.log("assets ready");
