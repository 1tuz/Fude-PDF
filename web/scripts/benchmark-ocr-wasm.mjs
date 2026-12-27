// Real local OCR and wasm benchmark; run from web: node --expose-gc scripts/benchmark-ocr-wasm.mjs
import { readFile, mkdtemp, writeFile, rm } from 'node:fs/promises';
import { createRequire } from 'node:module';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { spawnSync } from 'node:child_process';
import { performance } from 'node:perf_hooks';
import os from 'node:os';
import { createWorker } from 'tesseract.js';

const web = resolve(dirname(fileURLToPath(import.meta.url)), '..');
const fixtures = resolve(web, '../tests/fixtures');
const require = createRequire(import.meta.url);
const wasm = require('../src/wasm-node/fude.cjs'); wasm.init();
const output = await mkdtemp(join(web, '.ocr-benchmark-'));
const clock = () => performance.now();
const sec = (start) => Number(((clock() - start) / 1000).toFixed(3));
const mb = (value) => Number((value / 1048576).toFixed(1));
const memory = () => mb(process.memoryUsage().rss);
const poppler = (binary, args) => {
  const result = spawnSync(binary, args, { maxBuffer: 128 * 1024 * 1024 });
  if (result.status !== 0 || result.error) throw new Error(`${binary}: ${result.error ?? result.stderr.toString()}`);
  return result.stdout;
};
// Compare letters and digits, ignoring whitespace, case and punctuation. This CER is
// deliberately simpler than reading-order-aware scoring and is reported as such.
const normalize = (text) => Array.from(text.toLocaleLowerCase('ru').normalize('NFC')).filter((c) => /[\p{L}\p{N}]/u.test(c)).join('');
function cer(reference, actual) {
  const a = Array.from(normalize(reference)), b = Array.from(normalize(actual));
  let previous = Array.from({ length: b.length + 1 }, (_, index) => index);
  for (let i = 0; i < a.length; i++) {
    const next = [i + 1];
    for (let j = 0; j < b.length; j++) next.push(Math.min(next[j] + 1, previous[j + 1] + 1, previous[j] + (a[i] === b[j] ? 0 : 1)));
    previous = next;
  }
  return { referenceCharacters: a.length, recognizedCharacters: b.length, distance: previous[b.length], cer: Number((previous[b.length] / Math.max(1, a.length)).toFixed(4)) };
}
const words = (data) => (data.blocks ?? []).flatMap((b) => b.paragraphs.flatMap((p) => p.lines.flatMap((l) => l.words))).filter((w) => w.text.trim() && w.bbox.x1 > w.bbox.x0 && w.bbox.y1 > w.bbox.y0);
const workerOptions = { langPath: join(web, 'public/tessdata'), gzip: false, cacheMethod: 'none' };
let worker;
try {
  const scanPath = join(fixtures, 'scan-150dpi.pdf');
  const referencePath = join(fixtures, 'cyrillic-text.pdf');
  const scanBytes = await readFile(scanPath);
  const scanStart = clock();
  const scan = wasm.Engine.open(scanBytes, undefined);
  const scanOpenSeconds = sec(scanStart);
  const info = JSON.parse(scan.view()).view.pages[0];
  const imageInfo = JSON.parse(scan.listImages(info.id)).images[0];
  const image = scan.imageBytes(info.id, 0);
  const ref = poppler('pdftotext', ['-f', '1', '-l', '1', '-layout', referencePath, '-']).toString('utf8');
  let start = clock(); worker = await createWorker('rus+eng', 1, workerOptions); const loadSeconds = sec(start);
  start = clock(); const recognized = (await worker.recognize(Buffer.from(image), {}, { blocks: true })).data; const recognizeSeconds = sec(start);
  const found = words(recognized);
  const layer = found.map((w) => ({ text: w.text.trim(), x: w.bbox.x0 * info.width / imageInfo.width, y: w.bbox.y0 * info.height / imageInfo.height, w: (w.bbox.x1 - w.bbox.x0) * info.width / imageInfo.width, h: (w.bbox.y1 - w.bbox.y0) * info.height / imageInfo.height, confidence: w.confidence }));
  if (!layer.length) throw new Error('Tesseract returned no words');
  scan.apply(JSON.stringify({ op: 'setOcr', args: { pageId: info.id, layer: { language: 'rus+eng', words: layer, confidence: recognized.confidence } } }));
  start = clock();
  const pdf = scan.export(JSON.stringify({ entropy: Array(32).fill(13) }));
  const scanExportSeconds = sec(start);
  const report = JSON.parse(scan.lastExport());
  if (report.checks.some((check) => !check.ok)) throw new Error(`PDF export checks: ${JSON.stringify(report.checks)}`);
  const pdfPath = join(output, 'ocr.pdf'); await writeFile(pdfPath, pdf);
  const extracted = poppler('pdftotext', ['-f', '1', '-l', '1', '-layout', pdfPath, '-']).toString('utf8');
  const reopened = wasm.Engine.open(pdf, undefined);
  const reopenedText = JSON.parse(reopened.text())[0];
  if (!normalize(extracted).includes(normalize('Города России'))) throw new Error('Poppler could not extract the recognized title from the PDF');
  if (!normalize(reopenedText).includes(normalize('Города России'))) throw new Error('WASM could not extract the recognized title from the PDF');
  if (Buffer.compare(Buffer.from(image), Buffer.from(reopened.imageBytes(info.id, 0))) !== 0) throw new Error('Scan image changed after export');
  if (cer(ref, recognized.text).cer > 0.02 || cer(recognized.text, extracted).cer > 0.02) throw new Error('OCR or PDF extraction exceeds 2% normalized CER');
  const result = { platform: `${os.type()} ${os.release()} ${os.arch()}`, cpu: os.cpus()[0]?.model, node: process.version,
    ocrRusEng: { input: 'scan-150dpi.pdf, page 1, embedded JPEG', image: `${imageInfo.width}x${imageInfo.height}`, inputBytes: scanBytes.length, scanOpenSeconds, scanExportSeconds, loadSeconds, recognizeSeconds, words: found.length, confidence: recognized.confidence, sourceCer: cer(ref, recognized.text), exportedPdfCer: cer(ref, extracted), pdfExtractCer: cer(recognized.text, extracted), pdfBytes: pdf.length, exportChecks: report.checks, verifiedBy: ['WASM reopen/text', 'Poppler pdftotext', 'identical embedded image bytes'] } };
  scan.free(); reopened.free(); await worker.terminate(); worker = null;
  const largePath = join(fixtures, 'adobe-pdf32000-2008.pdf');
  const engReference = poppler('pdftotext', ['-f', '1', '-l', '1', '-layout', largePath, '-']).toString('utf8');
  const png = poppler('pdftoppm', ['-f', '1', '-l', '1', '-r', '150', '-singlefile', '-png', largePath]);
  start = clock(); worker = await createWorker('eng', 1, workerOptions); const engLoad = sec(start);
  start = clock(); const eng = (await worker.recognize(png, {}, { blocks: true })).data; const engTime = sec(start);
  if (cer(engReference, eng.text).cer > 0.05) throw new Error('English OCR exceeds 5% normalized CER');
  result.ocrEng = { input: 'adobe-pdf32000-2008.pdf, page 1 rasterized at 150 dpi', loadSeconds: engLoad, recognizeSeconds: engTime, words: words(eng).length, confidence: eng.confidence, sourceCer: cer(engReference, eng.text) };
  await worker.terminate(); worker = null;
  global.gc?.();
  const bigBytes = await readFile(largePath), before = memory();
  start = clock(); const big = wasm.Engine.open(bigBytes, undefined); const openSeconds = sec(start), afterOpen = memory();
  const pages = JSON.parse(big.view()).view.pages;
  const count = pages.length;
  start = clock();
  big.apply(JSON.stringify({ op: 'rotatePages', args: { pageIds: [pages[0].id], degrees: 90 } }));
  const rotateSeconds = sec(start);
  start = clock(); const bigPdf = big.export(JSON.stringify({ entropy: Array(32).fill(13) })); const exportSeconds = sec(start), afterExport = memory();
  const bigReport = JSON.parse(big.lastExport());
  if (bigReport.checks.some((check) => !check.ok)) throw new Error(`Large PDF export checks: ${JSON.stringify(bigReport.checks)}`);
  result.largePdf = { input: 'adobe-pdf32000-2008.pdf', inputBytes: bigBytes.length, pages: count, openSeconds, rotateSeconds, exportSeconds, outputBytes: bigPdf.length, rssMiB: { before, afterOpen, afterExport }, exportChecks: bigReport.checks };
  big.free();
  console.log(JSON.stringify(result, null, 2));
} finally { if (worker) await worker.terminate(); await rm(output, { recursive: true, force: true }); }
