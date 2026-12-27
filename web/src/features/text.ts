// Text, notes, links and images on pages: the dialogs of the tools and the hooks the
// viewer calls when the user clicks a page with one of these tools active.
import type { Glyph, Overlay, Rect } from "../engine/types";
import { registerAction, registerDialog } from "./registry";
import { applyOp, currentDoc, glyphsFor, openDialog, placedFor, reportError, runtime, select, toast, updateDoc } from "../state/actions";
import type { DocState, DialogState } from "../state/store";
import { addImageFile } from "../shell/shell";
import { byId, esc, pickFiles } from "../ui/dom";
import { confirmButtons, currentDialog, entry, note } from "../ui/dialog";
import type { DialogHandle } from "../ui/dialog";
import { glyphRect, hooks } from "../viewer/interactions";
import { unionRects } from "../viewer/geometry";
import { fitLines, intersects, paragraphLines } from "./text-flow";

const INK = "#142947";
/** Ascent of Manrope in em units: how far the first baseline sits below the top of a box. */
const ASCENT = 1.068;

type TextDialog = Extract<DialogState, { name: "text" }>;
type NoteDialog = Extract<DialogState, { name: "note" }>;
type LinkDialog = Extract<DialogState, { name: "link" }>;

/** Height of a text box with this text, as the writer lays it out. */
async function measuredHeight(object: Overlay): Promise<number> {
  const layout = await runtime()
    .client.layoutText({ text: object.text ?? "", font: object.font, size: object.size ?? 12, bold: object.bold, tracking: object.tracking ?? 0, lineHeight: object.lineHeight }, object.w)
    .catch(() => null);
  return layout ? Math.max(1, layout.height) : object.h;
}

function hex(fill: [number, number, number] | undefined): string {
  if (!fill) return INK;
  return "#" + fill.map((channel) => Math.round(Math.min(1, Math.max(0, channel)) * 255).toString(16).padStart(2, "0")).join("");
}

/** The run of glyphs on the baseline of `glyph` that reads as one line. */
export function lineOf(glyphs: Glyph[], glyph: Glyph): Glyph[] {
  const sameLine = glyphs.filter((item) => !item.hidden && Math.abs(item.bottom - glyph.bottom) <= glyph.size * 0.6).sort((a, b) => a.x - b.x);
  const start = sameLine.findIndex((item) => item === glyph);
  if (start < 0) return [glyph];
  let from = start;
  let to = start;
  while (from > 0 && sameLine[from].x - sameLine[from - 1].right <= glyph.size * 1.5) from--;
  while (to < sameLine.length - 1 && sameLine[to + 1].x - sameLine[to].right <= glyph.size * 1.5) to++;
  return sameLine.slice(from, to + 1);
}

export function lineText(line: Glyph[]): string {
  let text = "";
  for (const [index, glyph] of line.entries()) {
    if (index > 0 && glyph.x - line[index - 1].right > glyph.size * 0.25) text += " ";
    text += glyph.ch;
  }
  return text;
}

export function lineRect(line: Glyph[]): Rect {
  return unionRects(line.map(glyphRect));
}

/** Rewrites one line of the file: the old glyphs are removed, new text takes their place. */
export async function replaceLine(doc: DocState, pageId: number, line: Glyph[], text: string): Promise<boolean> {
  const first = line[0];
  const region = lineRect(line);
  const size = first.size;
  const replacement: Overlay = {
    id: 0,
    kind: "text",
    text,
    font: "manrope",
    size,
    color: hex(first.fill),
    align: "left",
    x: region.x,
    // The first baseline stays where the baseline of the original line was.
    y: first.bottom - ASCENT * size,
    w: Math.max(region.w, 10),
    h: Math.max(region.h, size * 1.3),
    opacity: 100,
    angle: 0,
  };
  replacement.h = await measuredHeight(replacement);
  const result = await applyOp(doc.id, { op: "replaceText", args: { pageId, edits: [{ region: { x: region.x - 1, y: region.y - 1, w: region.w + 2, h: region.h + 2 }, replacement, continuation: [] }] } });
  if (result) {
    const objects = result.snapshot.view.objects[String(pageId)] ?? [];
    const added = objects[objects.length - 1];
    if (added) select(doc.id, { kind: "object", pageId, objectId: added.id });
  }
  return !!result;
}

/** Focused multiline field with the caret at the end. */
function focusField(): HTMLTextAreaElement {
  const input = byId<HTMLTextAreaElement>("value");
  input.focus();
  input.setSelectionRange(input.value.length, input.value.length);
  return input;
}

// ----- dialogs -----------------------------------------------------------------------------

function textDialog(dialog: TextDialog, handle: DialogHandle): void {
  const doc = currentDoc();
  if (!doc) return handle.close();
  const object = dialog.objectId !== null ? (doc.snapshot.view.objects[String(dialog.pageId)] ?? []).find((item) => item.id === dialog.objectId) : null;
  const creating = !object;
  handle.setTitle(creating ? "Добавить текст" : "Изменить текст");
  handle.root.innerHTML = `<label>Текст<textarea id="value" rows="4" maxlength="4000">${esc(object?.text ?? "")}</textarea></label>${creating ? note("Текст останется текстом в сохранённом PDF: его можно будет искать и выделять.") : ""}${confirmButtons("saveText", creating ? "Добавить" : "Применить")}`;
  const input = focusField();
  registerAction("saveText", () => void (async () => {
    const text = input.value.trim();
    const current = currentDoc();
    if (!current) return;
    if (!text) {
      input.focus();
      return;
    }
    if (object) {
      const next: Overlay = { ...object, text };
      next.h = await measuredHeight(next);
      if (await applyOp(current.id, { op: "updateObject", args: { pageId: dialog.pageId, object: next } })) handle.close();
      return;
    }
    const page = current.snapshot.view.pages.find((item) => item.id === dialog.pageId);
    if (!page) return;
    const made: Overlay = { id: 0, kind: "text", text, font: "manrope", size: 18, color: INK, align: "left", x: Math.max(0, Math.min(page.width - 280, dialog.x ?? 60)), y: Math.max(0, Math.min(page.height - 40, dialog.y ?? 100)), w: 280, h: 24, opacity: 100, angle: 0 };
    made.h = await measuredHeight(made);
    const result = await applyOp(current.id, { op: "addObjects", args: { pageId: dialog.pageId, objects: [made] } });
    if (result) {
      updateDoc(current.id, (item) => ({ ...item, tool: "pointer" }));
      select(current.id, { kind: "object", pageId: dialog.pageId, objectId: result.change.created[0] });
      handle.close();
    }
  })());
}

function noteDialog(dialog: NoteDialog, handle: DialogHandle): void {
  const doc = currentDoc();
  if (!doc) return handle.close();
  const object = dialog.objectId !== null ? (doc.snapshot.view.objects[String(dialog.pageId)] ?? []).find((item) => item.id === dialog.objectId) : null;
  handle.setTitle(object ? "Заметка" : "Заметка на странице");
  handle.root.innerHTML = `<label>Текст заметки<textarea id="value" rows="5" maxlength="5000" placeholder="Например: проверить цифры перед печатью">${esc(object?.text ?? "")}</textarea></label><p>Заметка сохраняется как примечание PDF: его увидят и другие просмотрщики.</p>${object ? '<div class="row end"><button type="button" class="danger" data-action="deleteNote">Удалить заметку</button></div>' : ""}${confirmButtons("saveNote", object ? "Применить" : "Добавить")}`;
  const input = focusField();
  registerAction("deleteNote", () => {
    const current = currentDoc();
    if (current && dialog.objectId !== null) void applyOp(current.id, { op: "removeObjects", args: { pageId: dialog.pageId, ids: [dialog.objectId] } });
    handle.close();
  });
  registerAction("saveNote", () => {
    const text = input.value.trim();
    const current = currentDoc();
    if (!current) return;
    if (object) {
      void applyOp(current.id, { op: "updateObject", args: { pageId: dialog.pageId, object: { ...object, text } } });
      handle.close();
      return;
    }
    if (!text) {
      input.focus();
      return;
    }
    const page = current.snapshot.view.pages.find((item) => item.id === dialog.pageId);
    const x = Math.max(0, Math.min(page?.width ?? 595, dialog.x ?? 40));
    const y = Math.max(0, Math.min(page?.height ?? 842, dialog.y ?? 40));
    void applyOp(current.id, { op: "addObjects", args: { pageId: dialog.pageId, objects: [{ id: 0, kind: "note", text, x, y, w: 20, h: 20, color: "#ffce17", opacity: 100, angle: 0 }] } }).then((result) => {
      if (result) {
        updateDoc(current.id, (item) => ({ ...item, tool: "pointer" }));
        select(current.id, { kind: "object", pageId: dialog.pageId, objectId: result.change.created[0] });
      }
      handle.close();
    });
  });
}

function linkDialog(dialog: LinkDialog, handle: DialogHandle): void {
  const doc = currentDoc();
  if (!doc) return handle.close();
  const object = dialog.objectId !== null ? (doc.snapshot.view.objects[String(dialog.pageId)] ?? []).find((item) => item.id === dialog.objectId) : null;
  handle.setTitle(object ? "Ссылка" : "Добавить ссылку");
  const pages = doc.snapshot.view.pages.length;
  const onPage = !!object?.page;
  handle.root.innerHTML = `<label>Адрес в интернете<input id="url" autocomplete="off" maxlength="2000" placeholder="https://" value="${esc(object?.url ?? "")}"></label><div class="choice" role="group" aria-label="Куда ведёт ссылка"><button type="button" data-action="linkKind" data-kind="url" aria-pressed="${!onPage}">На сайт</button><button type="button" data-action="linkKind" data-kind="page" aria-pressed="${onPage}">На страницу документа</button></div><label id="pageField" ${onPage ? "" : "hidden"}>Страница<select id="page">${Array.from({ length: pages }, (_, index) => `<option value="${index + 1}" ${index + 1 === object?.page ? "selected" : ""}>Страница ${index + 1}</option>`).join("")}</select></label><p>Ссылку можно будет открыть в любом просмотрщике.</p>${confirmButtons("saveLink", object ? "Применить" : "Добавить")}`;
  const url = byId<HTMLInputElement>("url");
  url.focus();
  registerAction("linkKind", (_arg, _event, element) => {
    const page = element.dataset.kind === "page";
    byId("pageField").hidden = !page;
    for (const item of handle.root.querySelectorAll<HTMLElement>("[data-action='linkKind']")) item.setAttribute("aria-pressed", String((item.dataset.kind === "page") === page));
    (page ? byId<HTMLSelectElement>("page") : url).focus();
  });
  registerAction("saveLink", () => {
    const current = currentDoc();
    if (!current) return;
    const toPage = !byId("pageField").hidden;
    const address = url.value.trim();
    if (!toPage && !/^(https?:\/\/|mailto:)/i.test(address)) {
      toast("Введите адрес, начиная с https://");
      url.focus();
      return;
    }
    const rect: Overlay = object ?? { id: 0, kind: "link", x: dialog.rect?.x ?? 100, y: dialog.rect?.y ?? 100, w: dialog.rect?.w ?? 200, h: dialog.rect?.h ?? 24, color: "#6741df", opacity: 100, angle: 0 };
    const next: Overlay = { ...rect, url: toPage ? undefined : address, page: toPage ? Number(byId<HTMLSelectElement>("page").value) : undefined };
    if (object) {
      void applyOp(current.id, { op: "updateObject", args: { pageId: dialog.pageId, object: next } }).then(() => handle.close());
      return;
    }
    void applyOp(current.id, { op: "addObjects", args: { pageId: dialog.pageId, objects: [next] } }).then((result) => {
      if (result) updateDoc(current.id, (item) => ({ ...item, tool: "pointer" }));
      handle.close();
    });
  });
}

/** Changing a line of the file itself (double-click on its text). */
function lineEditor(doc: DocState, pageId: number, glyph: Glyph): void {
  void glyphsFor(doc.id, pageId).then((glyphs) => {
    if (currentDoc()?.id !== doc.id) return;
    const paragraph = paragraphLines(glyphs, glyph);
    const clickedLine = paragraph.find(line => line.includes(glyph)) ?? [glyph];
    const page = doc.snapshot.view.pages.find(item => item.id === pageId); if (!page) return;
    openDialog({ name: "editLine", pageId, objectId: null, x: 0, y: 0 });
    const handle = currentDialog(); if (!handle) return;
    handle.setTitle("Изменить текст PDF");
    const textOf = (lines: Glyph[][]) => lines.map(lineText).join(" ");
    const rect = unionRects(paragraph.map(lineRect));
    const defaultWidth = Math.max(10, Math.min(page.width - rect.x, rect.w));
    handle.root.innerHTML = `<label><input id="wholeParagraph" type="checkbox" ${paragraph.length > 1 ? "checked" : "disabled"}> Смежные строки как абзац (${paragraph.length})</label><label>Текст<textarea id="value" rows="6" maxlength="4000">${esc(textOf(paragraph))}</textarea></label><label>Ширина текста, пункты PDF<input id="textWidth" type="number" min="10" max="${Math.floor(page.width - rect.x)}" value="${Math.floor(defaultWidth)}"></label><label>Отступ сверху на следующей странице, пункты PDF<input id="nextTop" type="number" min="0" value="36"></label>${note("Проверьте выделенный текст: соседние строки определяются приблизительно. Текст будет записан шрифтом Manrope. Продолжение помещается на следующей странице при наличии свободного места; изображения и фон могут перекрываться.")}<label><input type="checkbox" id="confirmReplace"> Я проверил текст и место для продолжения</label>${confirmButtons("saveLine", "Заменить")}`;
    const input = focusField();
    byId<HTMLInputElement>("wholeParagraph").onchange = e => { const lines = (e.target as HTMLInputElement).checked ? paragraph : [clickedLine]; input.value = textOf(lines); const bounds = unionRects(lines.map(lineRect)); byId<HTMLInputElement>("textWidth").value = String(Math.floor(Math.max(10, Math.min(page.width - bounds.x, bounds.w)))); };
    registerAction("saveLine", () => void (async () => {
      const current = currentDoc(); if (!current || current.id !== doc.id) return;
      if (!byId<HTMLInputElement>("confirmReplace").checked) return toast("Подтвердите проверку текста и места");
      const text = input.value.trim(); if (!text) return toast("Введите текст");
      const lines = byId<HTMLInputElement>("wholeParagraph").checked ? paragraph : [clickedLine];
      const region = unionRects(lines.map(lineRect)); const width = Number(byId<HTMLInputElement>("textWidth").value); const nextTop = Number(byId<HTMLInputElement>("nextTop").value);
      if (!Number.isFinite(width) || width < 10 || width > page.width-region.x || !Number.isFinite(nextTop) || nextTop < 0) return toast("Проверьте ширину и отступ");
      const selected = new Set(lines.flat());
      const regions = lines.map(line => { const r = lineRect(line); return {x:r.x-0.5,y:r.y-0.5,w:r.w+1,h:r.h+1}; });
      if (glyphs.some(g => !g.hidden && !selected.has(g) && regions.some(r => intersects(r, glyphRect(g))))) return toast("Рядом другой текст: безопасно заменить выбранные строки нельзя", 7000);
      try {
        const size = glyph.size; const x = region.x; const y = Math.max(0, glyph.bottom - ASCENT * size - (glyph.bottom - lines[0][0].bottom));
        const style = {text, font:"manrope" as const, size, bold:glyph.bold};
        const layout = await runtime(doc.id).client.layoutText(style, width);
        const firstImages = await placedFor(doc.id, pageId);
        const obstacles: Rect[] = [
          ...glyphs.filter(g => !g.hidden && !selected.has(g)).map(glyphRect),
          ...(current.snapshot.view.objects[String(pageId)] ?? []),
          ...firstImages,
        ];
        const firstCount = fitLines(x, y, width, page.height, layout.lineHeight, obstacles);
        if (!firstCount) return toast("На странице нет места для текста");
        const firstLines = layout.lines.slice(0, firstCount), rest = layout.lines.slice(firstCount);
        const base: Overlay = {id:0,kind:"text",text:firstLines.map(line=>line.text).join("\n"),font:"manrope",size,bold:glyph.bold,color:hex(glyph.fill),align:"left",x,y,w:width,h:firstLines.length*layout.lineHeight,opacity:100,angle:0};
        const continuation: {pageId:number;object:Overlay}[] = [];
        if (rest.length) {
          const next = current.snapshot.view.pages[current.snapshot.view.pages.findIndex(p=>p.id===pageId)+1];
          if (!next) return toast("Текст не помещается: следующей страницы нет", 6000);
          const nextWidth = Math.min(width, next.width-x); const height = rest.length * layout.lineHeight;
          if (nextWidth < width || nextTop + height > next.height) return toast("Продолжение не помещается на следующей странице", 6000);
          continuation.push({pageId:next.id,object:{...base,text:rest.map(line=>line.text).join("\n"),y:nextTop,h:height}});
        }
        for (const part of [{pageId,object:base},...continuation]) {
          const otherGlyphs = part.pageId === pageId ? glyphs.filter(g => !selected.has(g)) : await glyphsFor(doc.id,part.pageId);
          const others = current.snapshot.view.objects[String(part.pageId)] ?? [];
          const images = await placedFor(doc.id,part.pageId);
          const box = {x:part.object.x,y:part.object.y,w:part.object.w,h:part.object.h};
          if (otherGlyphs.some(g=>!g.hidden && intersects(box,glyphRect(g))) || others.some(o=>intersects(box,o)) || images.some(image=>intersects(box,image))) return toast("Текст пересечёт другое содержимое. Измените ширину или отступ", 7000);
        }
        if (currentDoc()?.id !== doc.id || currentDoc()?.snapshot.view.revision !== doc.snapshot.view.revision) return toast("Документ изменился. Откройте редактор текста снова");
        const edits = regions.map((r,i) => ({region:r,replacement:i===0 ? base : null,continuation:i===0 ? continuation : []}));
        const result = await applyOp(doc.id,{op:"replaceText",args:{pageId,edits}});
        if (result) { if (result.change.created[0]) select(doc.id,{kind:"object",pageId,objectId:result.change.created[0]}); handle.close(); }
      } catch (error) { reportError(error); }
    })());
  }).catch(reportError);
}

export function register(): void {
  registerDialog("text", (dialog, handle) => textDialog(dialog as TextDialog, handle));
  registerDialog("note", (dialog, handle) => noteDialog(dialog as NoteDialog, handle));
  registerDialog("link", (dialog, handle) => linkDialog(dialog as LinkDialog, handle));
  registerDialog("editLine", () => undefined);
  registerDialog("shape", (_dialog, handle) => {
    handle.root.innerHTML = `<p>Выберите, что нарисовать, и проведите по странице.</p>${entry("addShape:square", "square", "Прямоугольник")}${entry("addShape:circle", "circle", "Эллипс")}${entry("addInk", "pen-line", "Рисунок от руки")}`;
  });

  hooks.openText = (doc, pageId, x, y, objectId) => openDialog({ name: "text", pageId, objectId: objectId ?? null, x, y });
  hooks.openNote = (doc, pageId, x, y, objectId) => openDialog({ name: "note", pageId, objectId: objectId ?? null, x, y });
  hooks.openLink = (doc, pageId, rect) => openDialog({ name: "link", pageId, objectId: null, rect });
  hooks.placeImage = (doc, pageId, x, y) => {
    void pickFiles("image/png,image/jpeg").then(([file]) => { if (file && currentDoc()?.id === doc.id) void addImageFile(file, pageId, { x, y }); });
  };
  hooks.editText = (doc, pageId, glyph) => lineEditor(doc, pageId, glyph);

  registerAction("addText", () => {
    const doc = currentDoc();
    if (doc) openDialog({ name: "text", pageId: doc.snapshot.view.pages[doc.page]?.id ?? 0, objectId: null, x: 60, y: 100 });
  });
  registerAction("text", () => setToolFor("text"));
  registerAction("image", () => setToolFor("image"));
  registerAction("addImage", () => byId<HTMLInputElement>("photo").click());
  registerAction("addLink", () => {
    const doc = currentDoc();
    if (doc) openDialog({ name: "link", pageId: doc.snapshot.view.pages[doc.page]?.id ?? 0, objectId: null, rect: { x: 60, y: 120, w: 200, h: 24 } });
  });
  registerAction("addNote", () => {
    const doc = currentDoc();
    if (doc) openDialog({ name: "note", pageId: doc.snapshot.view.pages[doc.page]?.id ?? 0, objectId: null, x: 60, y: 80 });
  });
  registerAction("addShape", (arg) => {
    const kind = arg === "circle" ? "circle" : "square";
    const doc = currentDoc();
    if (!doc) return;
    updateDoc(doc.id, (item) => ({ ...item, shapeKind: kind, tool: "shape" }));
    currentDialog()?.close();
  });
  registerAction("addInk", () => {
    const doc = currentDoc();
    if (!doc) return;
    updateDoc(doc.id, (item) => ({ ...item, tool: "ink" }));
    currentDialog()?.close();
  });
}

function setToolFor(tool: "text" | "image"): void {
  const doc = currentDoc();
  if (doc) updateDoc(doc.id, (item) => ({ ...item, tool }));
}
