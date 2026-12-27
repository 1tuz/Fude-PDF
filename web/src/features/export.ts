import { registerAction, registerDialog } from "./registry";
import { addImage, applyOp, currentDoc, exportBytes, openDialog, reportError, runCancellable, savePdfCopy, toast } from "../state/actions";
import { objectsOf, type DocState } from "../state/store";
import { currentDialog, entry, field, note } from "../ui/dialog";
import { byId, fileBase, readFileBytes, saveBlob } from "../ui/dom";
import { canShareFiles, printImages, shareFiles } from "../ui/download";
import { PdfDocs } from "../viewer/pdfdocs";
import { trigger } from "../shell/shell";

async function raster(doc: DocState, format: "print" | "png" | "jpeg", all: boolean, password: string) {
  const copy = await exportBytes(doc.id);
  if (!copy) return;
  const docs = new PdfDocs();
  const result = await runCancellable(doc.id, "Подготовка страниц…", async (signal, progress) => {
    const images: Blob[] = [];
    const pdf = await docs.load("output", copy.bytes, password);
    const indices = all ? doc.snapshot.view.pages.map((_, i) => i) : [doc.page];
    for (const [i,index] of indices.entries()) {
      if (signal.aborted) break;
      progress(`Страница ${i+1} из ${indices.length}…`);
      const page = await pdf.getPage(index+1);
      const size = page.getViewport({scale:1});
      const viewport = page.getViewport({scale:Math.min(2, 8192 / Math.max(size.width,size.height), Math.sqrt(16000000/(size.width*size.height)))});
      const canvas = document.createElement("canvas");
      canvas.width = Math.ceil(viewport.width);
      canvas.height = Math.ceil(viewport.height);
      const task = page.render({canvas,viewport});
      const cancel = () => task.cancel();
      signal.addEventListener("abort", cancel, {once:true});
      try { await task.promise; } finally { signal.removeEventListener("abort",cancel); }
      const mime = format === "jpeg" ? "image/jpeg" : "image/png";
      const image = await new Promise<Blob | null>(resolve => canvas.toBlob(resolve,mime,0.94));
      canvas.width = canvas.height = 0;
      page.cleanup();
      if (!image) throw new Error("Не удалось подготовить изображение");
      if (signal.aborted) break;
      if (format === "print") images.push(image);
      else saveBlob(image, `${fileBase(doc.name)}-${index+1}.${format}`, mime);
    }
    return signal.aborted ? [] : images;
  }).finally(() => docs.drop("output"));
  if (result.ok && result.value.length && !(await printImages(result.value, doc.name))) toast("Браузер заблокировал печать. Сохраните копию PDF и распечатайте её.",7000);
}

export function register(): void {
  for (const name of ["export","print"] as const) registerAction(name, () => {
    if (currentDoc()?.status === "ready") openDialog({name});
    else toast("Сначала откройте PDF");
  });
  registerDialog("file", (_dialog, handle, doc) => {
    handle.setBody(entry("fileCommand:open","file-plus-2","Открыть PDF") +
      entry("fileCommand:merge","layers","Объединить PDF") +
      entry("fileCommand:metadata","settings-2","Свойства документа") +
      entry("fileCommand:export","download","Сохранить копию") +
      entry("fileCommand:print","printer","Печать") +
      entry("fileCommand:settings","settings-2","Настройки и восстановление") +
      entry("fileCommand:closeTab:"+doc.id,"x","Закрыть документ"));
  });
  registerAction("fileCommand", arg => { currentDialog()?.close(); trigger(arg); });
  registerDialog("export", (_dialog, handle, doc) => {
    handle.setBody(field("outName","Название копии",fileBase(doc.name)+" — копия") +
      (doc.snapshot.flags.signed ? note("После изменения документа его цифровая подпись потеряет силу.") : "") +
      entry("out:pdf","download","PDF · все страницы","Текст и векторные объекты сохраняются") +
      entry("out:png","image","PNG · текущая страница") +
      entry("out:jpeg","image","JPEG · текущая страница") +
      '<label class="check"><input type="checkbox" id="allImages">Экспортировать все страницы отдельными изображениями</label>' +
      '<label>Пароль защищённой копии для вывода в изображения<input type="password" id="outPassword" autocomplete="off"></label>' +
      (canShareFiles() ? entry("out:share","share-2","Поделиться PDF") : "") +
      entry("fileCommand:print","printer","Печать"));
    const all = byId<HTMLInputElement>("allImages");
    all.onchange = () => {
      for (const ext of ["png","jpeg"]) handle.root.querySelector(`[data-action="out:${ext}"] span`)!.textContent = ext.toUpperCase()+" · "+(all.checked?"все страницы":"текущая страница");
    };
  });
  registerAction("out", arg => void (async () => {
    const doc = currentDoc();
    if (!doc) return;
    const name = fileBase(byId<HTMLInputElement>("outName").value.trim().replace(/[\\/]/g,"-")) || "Копия";
    const password = byId<HTMLInputElement>("outPassword").value;
    const all = byId<HTMLInputElement>("allImages").checked;
    currentDialog()?.close();
    if (arg === "pdf") {
      const copy = await savePdfCopy(doc.id,{name:name+".pdf"});
      const compressed = copy?.report.compressed;
      if (copy && compressed) {
        const delta = copy.report.originalLen - copy.bytes.length;
        toast(`До сжатия ${Math.ceil(copy.report.originalLen/1024)} КБ, копия ${Math.ceil(copy.bytes.length/1024)} КБ. ${delta > 0 ? "Экономия " + Math.round(100 * delta / copy.report.originalLen) + "%" : "Размер не уменьшился."}`, 8500);
      } else if (copy && !copy.report.warnings.length) toast(`Копия подготовлена · ${copy.report.pages} стр. · ${Math.ceil(copy.bytes.length/1024)} КБ`);
    } else if (arg === "share") {
      const copy = await exportBytes(doc.id);
      if (copy && !await shareFiles([{name:name+".pdf",bytes:copy.bytes,mime:"application/pdf"}],name)) saveBlob(copy.bytes,name+".pdf");
    } else if (arg === "png" || arg === "jpeg") await raster({...doc,name},arg,all,password);
  })().catch(reportError));
  registerDialog("print", (_dialog, handle, doc) => {
    if (!doc.snapshot.flags.printAllowed) return handle.setBody(note("Владелец документа ограничил печать."));
    handle.setBody('<label>Страницы<select><option value="all">Все страницы</option><option value="one">Текущая страница</option></select></label><label>Пароль копии, если защищена<input type="password" autocomplete="off"></label><button class="primary">Печать</button>');
    handle.root.querySelector("button")!.onclick = () => {
      const all = handle.root.querySelector("select")!.value === "all";
      const password = handle.root.querySelector("input")!.value;
      handle.close();
      void raster(doc,"print",all,password).catch(reportError);
    };
  });
  registerDialog("replaceImage", (dialog, handle, doc) => {
    if (dialog.name !== "replaceImage") return;
    handle.setBody('<label>Новое изображение<input type="file" accept="image/png,image/jpeg"></label>'+note("Рамка изображения останется на месте.")+'<button class="primary">Заменить</button>');
    handle.root.querySelector("button")!.onclick = () => void (async () => {
      const f = handle.root.querySelector("input")!.files?.[0];
      if (!f || f.size > 25e6) { toast("Выберите PNG или JPEG до 25 МБ"); return; }
      const src = await addImage(doc.id, await readFileBytes(f), f.name);
      if (src === null) return;
      const {pageId,objectId} = dialog;
      const object = objectsOf(doc,pageId).find(o => o.id === objectId);
      const selection = doc.selection;
      const result = object ? await applyOp(doc.id,{op:"updateObject",args:{pageId,object:{...object,src}}})
        : selection?.kind === "image" && await applyOp(doc.id,{op:"replaceImage",args:{pageId,src,xobject:selection.xobject,occurrence:selection.occurrence}});
      if (result) handle.close();
    })().catch(reportError);
  });
}
