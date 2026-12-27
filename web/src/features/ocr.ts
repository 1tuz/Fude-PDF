import { createWorker } from "tesseract.js";
import { store, applyOp, currentDoc, glyphsFor, goPage, openDialog, runCancellable, runtime, setMode, toast, updateDoc } from "../state/actions";
import { getViewer } from "../shell/shell";
import { PdfDocs, renderBitmap } from "../viewer/pdfdocs";
import { specForPage } from "../viewer/viewer";
import { registerAction, registerDialog } from "./registry";

export function register(): void {
  registerAction("ocr", () => { const doc = currentDoc(); if (doc) { setMode(doc.id, "ocr"); openDialog({ name: "ocr" }); } });
  registerAction("ocrShow", () => {
    const doc = currentDoc();
    if (!doc) return;
    const visible = !doc.ocrVisible;
    updateDoc(doc.id, (item) => ({ ...item, ocrVisible: visible }));
    void (async () => {
      for (const page of doc.snapshot.view.pages) {
        const glyphs = visible ? await glyphsFor(doc.id, page.id) : [];
        if (currentDoc()?.id !== doc.id || currentDoc()?.ocrVisible !== visible) return;
        getViewer().setMarks(page.id, glyphs.filter((glyph) => glyph.hidden).map((glyph) => ({ rect: { x: glyph.x, y: glyph.top, w: glyph.right - glyph.x, h: glyph.bottom - glyph.top }, kind: "suggest" as const })));
      }
    })();
  });
  registerDialog("ocr", (_dialog, handle, doc) => {
    const scores = doc.snapshot.view.pages.map((page, index) => {
      const score = doc.snapshot.view.ocr[String(page.id)];
      return score === undefined ? "" : `<button type="button" data-page="${index}">Страница ${index + 1}: ${Math.round(score)}%${score < 70 ? " — проверьте" : ""}</button>`;
    }).join("");
    handle.setBody(`<p>Распознавание выполняется на устройстве. Языковые модели загружаются с этого сайта; при первом запуске может понадобиться сеть. Оценка не гарантирует точность.</p><label>Язык <select><option value="rus+eng">Русский и английский</option><option value="rus">Русский</option><option value="eng">Английский</option><option value="jpn">日本語</option><option value="jpn+eng">日本語 + English</option></select></label><label><input type="checkbox" checked> Все страницы</label><div>${scores}</div><button type="button" class="primary">Распознать</button>`);
    if (store.get().settings.language === "ja") handle.root.querySelector<HTMLSelectElement>("select")!.value = "jpn+eng";
    handle.root.querySelectorAll<HTMLButtonElement>("[data-page]").forEach((button) => button.onclick = () => { handle.close(); goPage(doc.id, Number(button.dataset.page)); });
    handle.root.querySelector<HTMLButtonElement>(".primary")!.onclick = () => {
      const language = handle.root.querySelector<HTMLSelectElement>("select")!.value;
      const pages = handle.root.querySelector<HTMLInputElement>('input[type="checkbox"]')!.checked ? doc.snapshot.view.pages : [doc.snapshot.view.pages[doc.page]];
      handle.close();
      void runCancellable(doc.id, "Загрузка OCR…", async (signal, setLabel) => {
        const worker = await createWorker(language, 1, { workerPath: new URL("./ocr/worker.min.js", document.baseURI).href, corePath: new URL("./ocr", document.baseURI).href, langPath: new URL("./tessdata", document.baseURI).href, gzip: false, workerBlobURL: false });
        const docs = new PdfDocs();
        try {
          for (const [index, page] of pages.entries()) {
            if (signal.aborted) break;
            setLabel(`Распознавание ${index + 1} / ${pages.length}…`);
            const source = specForPage(doc, runtime(doc.id), doc.snapshot.render.find((item) => item.id === page.id), 0);
            if (!source.spec || !source.bytes) throw new Error("Не удалось получить страницу для OCR");
            await docs.load(source.spec.key, source.bytes);
            const bitmap = await renderBitmap(docs, source.spec, 2, { cancelled: signal.aborted });
            if (!bitmap) throw new Error("Не удалось отрисовать страницу для OCR");
            const result = await worker.recognize(bitmap.canvas, {}, { blocks: true });
            if (signal.aborted) break;
            const words = (result.data.blocks ?? []).flatMap((b) => b.paragraphs.flatMap((p) => p.lines.flatMap((line) => line.words))).filter((w) => w.text.trim() && w.bbox.x1 > w.bbox.x0 && w.bbox.y1 > w.bbox.y0).map((w) => ({ text: w.text.trim(), x: w.bbox.x0 * page.width / bitmap.width, y: w.bbox.y0 * page.height / bitmap.height, w: (w.bbox.x1 - w.bbox.x0) * page.width / bitmap.width, h: (w.bbox.y1 - w.bbox.y0) * page.height / bitmap.height, confidence: w.confidence }));
            if (!(await applyOp(doc.id, { op: "setOcr", args: { pageId: page.id, layer: { language, words, confidence: result.data.confidence } } }))) throw new Error("Не удалось сохранить слой OCR");
          }
          if (!signal.aborted) toast("Распознавание завершено. Сохраните PDF, чтобы записать текстовый слой.");
        } finally { await worker.terminate(); for (const page of pages) { const source = specForPage(doc, runtime(doc.id), doc.snapshot.render.find((item) => item.id === page.id), 0); if (source.spec) docs.drop(source.spec.key); } }
      });
    };
  });
}
