import { createImagesPdf } from "../engine/client";
import { currentDoc, openDialog, openDocument, reportError, runTask, runtime, toast } from "../state/actions";
import { saveBlob, fileBase } from "../ui/dom";
import { registerAction, registerDialog } from "./registry";

/** Whether any page carries text, including an invisible layer of recognised words. */
async function hasText(docId: number, pages: { id: number }[]): Promise<boolean> {
  const client = runtime(docId).client;
  for (const page of pages) {
    if ((await client.pageText(page.id)).some((glyph) => glyph.ch.trim())) return true;
  }
  return false;
}

export function register(): void {
  for (const kind of ["docx", "xlsx"] as const) registerAction(kind, () => {
    const doc = currentDoc();
    if (!doc) return;
    void (async () => {
      const bytes = await runTask(doc.id, "Преобразование…", async () => {
        // A scan without a recognised layer would turn into a Word file without a single word.
        if (!(await hasText(doc.id, doc.snapshot.view.pages))) {
          toast("В документе нет текста, только изображения. Распознайте текст (OCR) и повторите преобразование.", 8000);
          return null;
        }
        return kind === "docx" ? runtime(doc.id).client.toDocx(doc.name) : runtime(doc.id).client.toXlsx();
      });
      if (bytes) saveBlob(bytes, `${fileBase(doc.name)}.${kind}`, kind === "docx" ? "application/vnd.openxmlformats-officedocument.wordprocessingml.document" : "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet");
    })();
  });
  registerAction("archive", () => toast("PDF/A-2a пока недоступен: движок не создаёт обязательную структуру документа.", 8000));
  registerAction("extractImages", () => {
    const doc = currentDoc();
    if (!doc) return;
    void (async () => {
      const result = await runTask(doc.id, "Извлечение изображений…", async () => {
        const images: { bytes: Uint8Array; name: string; mime: string }[] = [];
        let skipped = 0;
        for (const [pageIndex, page] of doc.snapshot.view.pages.entries()) {
          const list = await runtime(doc.id).client.listImages(page.id);
          skipped += list.skipped;
          for (const [index, info] of list.images.entries()) images.push({ bytes: await runtime(doc.id).client.imageBytes(page.id, index), name: `${fileBase(doc.name)}-${pageIndex + 1}-${index + 1}.${info.mime === "image/jpeg" ? "jpg" : "png"}`, mime: info.mime });
        }
        return { images, skipped };
      });
      if (!result) return;
      for (const image of result.images) saveBlob(image.bytes, image.name, image.mime);
      toast(`Извлечено изображений: ${result.images.length}${result.skipped ? `; пропущено: ${result.skipped}` : ""}`, 6000);
    })();
  });
  registerAction("imagesToPdf", () => openDialog({ name: "imagesToPdf" }));
  registerDialog("imagesToPdf", (dialog, handle) => {
    if (dialog.name !== "imagesToPdf") return;
    handle.setBody(`<p>Изображения будут добавлены в выбранном порядке.</p><label>Изображения <input type="file" accept="image/*" multiple></label><label>Размер страницы <select><option value="fit">По изображению</option><option value="a4">A4</option><option value="letter">Letter</option></select></label><button class="primary" type="button">Создать PDF</button><p class="hint" role="status"></p>`);
    const input = handle.root.querySelector<HTMLInputElement>("input")!;
    const button = handle.root.querySelector<HTMLButtonElement>("button")!;
    const status = handle.root.querySelector<HTMLElement>('[role="status"]')!;
    const updateButton = () => { button.hidden = button.disabled = !input.files?.length && !dialog.files?.length;
      handle.root.querySelector("select")!.closest("label")!.hidden = button.hidden; };
    input.onchange = updateButton;
    updateButton();
    button.onclick = () => void (async () => {
      const files = input.files?.length ? Array.from(input.files) : (dialog.files ?? []).map((item) => item.file);
      if (!files.length) { status.textContent = "Выберите изображения"; return; }
      button.disabled = true;
      try {
        // Decode in the browser so all accepted image formats become engine-supported JPEGs.
        const images: Uint8Array[] = [];
        for (const file of files) {
          const bitmap = await createImageBitmap(file);
          const canvas = document.createElement("canvas"); canvas.width = bitmap.width; canvas.height = bitmap.height;
          const context = canvas.getContext("2d")!; context.fillStyle = "white"; context.fillRect(0, 0, canvas.width, canvas.height); context.drawImage(bitmap, 0, 0); bitmap.close();
          const blob = await new Promise<Blob | null>((resolve) => canvas.toBlob(resolve, "image/jpeg", 0.94));
          if (!blob) throw new Error("Не удалось прочитать изображение");
          images.push(new Uint8Array(await blob.arrayBuffer()));
        }
        const size = handle.root.querySelector<HTMLSelectElement>("select")!.value as "fit" | "a4" | "letter";
        const bytes = await createImagesPdf(images, size);
        handle.close(); await openDocument({ bytes, name: "Изображения.pdf" });
      } catch (error) { reportError(error); } finally { button.disabled = false; }
    })();
  });
  registerAction("convert", () => openDialog({ name: "convert" }));
  registerDialog("convert", (_dialog, handle) => handle.setBody(`<p>Выберите формат в разделе «Все инструменты».</p><button type="button" data-action="docx">Word</button><button type="button" data-action="xlsx">Excel</button><button type="button" data-action="export">PDF, JPEG и PNG</button>`));
}
