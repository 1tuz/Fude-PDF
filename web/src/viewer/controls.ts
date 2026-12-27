// Controls laid over a page: form fields to fill, note icons to open, links to follow.
// Rebuilt only when the document revision or the mode changes.
import type { Field } from "../engine/types";
import { applyOp, currentDoc, goPage, openDialog, runtime, store, toast } from "../state/actions";
import type { DocState } from "../state/store";
import { icon } from "../ui/dom";
import { frameOf, rectToView } from "./geometry";
import type { PageUi, PageView } from "./pageview";
import type { PdfDocs, PdfSpec } from "./pdfdocs";
import { allowedUrl, annotationRect, staleAnnotation, targetPageIndex, type AnnotationRecord } from "./pdf-annotations";

export interface ControlHandlers {
  /** Opens the editor of a note at the icon. */
  openNote?: (doc: DocState, pageId: number, objectId: number, anchor: HTMLElement) => void;
}

export const controlHandlers: ControlHandlers = {};

// Keep prior annotation geometry so deleting one object never hides unrelated source comments.
const annotationHistory = new Map<number, Map<number, Map<string, AnnotationRecord>>>();
function rememberAnnotations(doc: DocState): void {
  let pages = annotationHistory.get(doc.id);
  if (!pages) annotationHistory.set(doc.id, pages = new Map());
  for (const [pageId, objects] of Object.entries(doc.snapshot.view.objects)) {
    const entries = objects.filter(o => o.kind === "link" || o.kind === "note");
    if (!entries.length) continue;
    let records = pages.get(Number(pageId));
    if (!records) pages.set(Number(pageId), records = new Map());
    for (const o of entries) {
      const key = `${o.id}:${o.kind}:${o.x}:${o.y}:${o.w}:${o.h}`;
      if (!records.has(key)) records.set(key, {id:o.id,kind:o.kind,x:o.x,y:o.y,w:o.w,h:o.h});
    }
  }
}
store.subscribe((state, previous) => {
  for (const doc of state.docs) {
    const old = previous.docs.find(item => item.id === doc.id);
    if (old?.snapshot !== doc.snapshot) { if (old) rememberAnnotations(old); rememberAnnotations(doc); }
  }
  for (const id of annotationHistory.keys()) if (!state.docs.some(doc => doc.id === id)) annotationHistory.delete(id);
});

function openUrl(url: string): boolean {
  if (!allowedUrl(url)) return false;
  window.open(url, "_blank", "noopener,noreferrer");
  return true;
}

function fieldControl(doc: DocState, field: Field, zoom: number): HTMLElement {
  const name = `«${field.name}»`;
  let control: HTMLElement;
  if (field.type === "checkbox" || field.type === "radio") {
    const button = document.createElement("button");
    button.type = "button";
    button.className = "hit";
    button.title = `${field.type === "radio" ? "Переключатель" : "Флажок"} ${name}`;
    button.setAttribute("aria-pressed", field.value ? "true" : "false");
    const mark = document.createElement("span");
    mark.className = field.type === "radio" ? "circle" : "box";
    mark.classList.toggle("on", !!field.value);
    button.append(mark);
    button.style.cssText = "all:unset;display:block;width:100%;height:100%;cursor:pointer;box-shadow:none";
    button.addEventListener("click", () => {
      const on = field.type === "radio" ? true : !field.value;
      void applyOp(doc.id, { op: "setFieldValue", args: { name: field.name, value: on ? (field.export ?? "Yes") : "", export: field.export ?? null } });
    });
    control = button;
  } else if (field.type === "combobox" || field.type === "list") {
    const select = document.createElement("select");
    select.title = `Список ${name}`;
    select.setAttribute("aria-label", `Список ${name}`);
    if (field.type === "combobox" || !field.value) {
      const empty = document.createElement("option");
      empty.value = "";
      empty.textContent = field.type === "combobox" ? "—" : "";
      select.append(empty);
    }
    for (const option of field.options ?? []) {
      const item = document.createElement("option");
      item.value = option;
      item.textContent = option;
      item.selected = option === field.value;
      select.append(item);
    }
    select.value = field.value ?? "";
    select.addEventListener("change", () => void applyOp(doc.id, { op: "setFieldValue", args: { name: field.name, value: select.value } }));
    control = select;
  } else {
    const input = document.createElement(field.multiline ? "textarea" : "input");
    if (!(field.multiline)) input.setAttribute("type", "text");
    input.title = `Текстовое поле ${name}`;
    input.setAttribute("aria-label", `Текстовое поле ${name}`);
    input.value = field.value ?? "";
    input.autocomplete = "off";
    let committed = field.value ?? "";
    const commit = () => {
      const value = input.value;
      if (value === committed) return;
      const previous = committed;
      committed = value;
      void applyOp(doc.id, { op: "setFieldValue", args: { name: field.name, value } }).then(result => { if (!result && committed === value) committed = previous; });
    };
    input.addEventListener("change", commit);
    input.addEventListener("blur", commit);
    control = input;
  }
  if (control instanceof HTMLTextAreaElement && field.multiline) control.style.padding = "2px 3px";
  return control;
}

/** Form fields, notes and links of the page. */
export function renderControls(view: PageView, doc: DocState, ui: PageUi, key: string, docs: PdfDocs, spec: PdfSpec | null, bytes: Uint8Array | null): void {
  const host = view.controls;
  if (!host) return;
  if (view.controlsKey === key) return;
  view.controlsKey = key;
  host.replaceChildren();
  host.dataset.pdfAnnotationsReady = spec && bytes ? "false" : "true";
  const zoom = view.zoom;
  for (const [pageId, field] of doc.snapshot.view.fields) {
    if (pageId !== view.info.id) continue;
    const box = document.createElement("div");
    box.className = "fieldBox mark";
    box.dataset.field = field.name;
    const centre = frameOf(view.info, { x: field.x, y: field.y, w: field.w, h: field.h, angle: 0 });
    box.style.left = `${(centre.cx - field.w / 2) * zoom}px`;
    box.style.top = `${(centre.cy - field.h / 2) * zoom}px`;
    box.style.width = `${field.w * zoom}px`;
    box.style.height = `${field.h * zoom}px`;
    box.style.fontSize = `${Math.max(6, Math.min(field.h * zoom * 0.68, 120))}px`;
    box.style.transform = centre.angle ? `rotate(${centre.angle}deg)` : "";
    box.append(fieldControl(doc, field, zoom));
    host.append(box);
  }
  for (const object of ui.objects) {
    const frame = frameOf(view.info, object);
    if (object.kind === "note") {
      const button = document.createElement("button");
      button.type = "button";
      button.className = "noteIcon";
      button.title = "Заметка";
      button.setAttribute("aria-label", object.text ? `Заметка: ${object.text}` : "Заметка");
      button.dataset.object = String(object.id);
      const corner = viewPoint(view, object.x, object.y);
      button.style.left = `${corner.x * zoom}px`;
      button.style.top = `${corner.y * zoom}px`;
      button.innerHTML = icon("message-square", 13);
      button.addEventListener("click", () => {
        if (controlHandlers.openNote) controlHandlers.openNote(doc, view.info.id, object.id, button);
        else openDialog({name:"note", pageId:view.info.id, objectId:object.id, x:object.x, y:object.y});
      });
      host.append(button);
    } else if (object.kind === "link") {
      const bounds = rectToView(view.info, object);
      const link = document.createElement("a");
      link.className = "linkHit mark";
      link.dataset.pdfLinkObject = String(object.id);
      link.href = object.url && allowedUrl(object.url) ? object.url : "#";
      link.title = object.url ? object.url : object.page ? `Страница ${object.page}` : "Ссылка";
      link.setAttribute("aria-label", link.title);
      link.style.left = `${bounds.x * zoom}px`;
      link.style.top = `${bounds.y * zoom}px`;
      link.style.width = `${bounds.w * zoom}px`;
      link.style.height = `${bounds.h * zoom}px`;
      link.addEventListener("click", (event) => {
        event.preventDefault();
        if (object.url && !openUrl(object.url)) return;
        if (object.page) {
          if (host.dataset.pdfAnnotationsReady !== "true") return toast("Ссылка загружается");
          goPage(doc.id, object.page - 1, true);
        }
      });
      host.append(link);
    }
  }
  if (spec && bytes) void renderPdfAnnotations(view, doc, ui, key, docs, spec, bytes);
}

/** Original PDF links and comments that are not represented by editable model objects. */
async function renderPdfAnnotations(view: PageView, doc: DocState, ui: PageUi, key: string, docs: PdfDocs, spec: PdfSpec, bytes: Uint8Array): Promise<void> {
  const host = view.controls;
  if (!host) return;
  try {
    const pdf = await docs.load(spec.key, bytes);
    const page = await pdf.getPage(spec.index + 1);
    const annotations = await page.getAnnotations({intent:"display"});
    if (view.controls !== host || view.controlsKey !== key || currentDoc()?.id !== doc.id) return;
    const commands = runtime(doc.id).client.commands;
    const history = Array.from(annotationHistory.get(doc.id)?.get(view.info.id)?.values() ?? []);
    const current = ui.objects.filter(o => o.kind === "link" || o.kind === "note");
    for (const raw of annotations) {
      const annotation = raw as {subtype?:string;rect?:number[];url?:string;dest?:unknown;contentsObj?:{str?:string};titleObj?:{str?:string}};
      if (!annotation.rect) continue;
      const rect = annotationRect(annotation.rect, page.view, spec); if (!rect) continue;
      const overlaps = (kind: string) => ui.objects.find(object => object.kind === kind && Math.abs(object.x-rect.x)<2 && Math.abs(object.y-rect.y)<2 && Math.abs(object.w-rect.w)<2 && Math.abs(object.h-rect.h)<2);
      if (annotation.subtype === "Link") {
        const url = allowedUrl(annotation.url) ? annotation.url : null;
        if (!url && !(typeof annotation.dest === "string" || Array.isArray(annotation.dest))) continue;
        const object = overlaps("link");
        if (!object && staleAnnotation("link", rect, history, current)) continue;
        if (object && commands.some(op => op.op === "updateObject" && op.args.pageId === view.info.id && op.args.object.id === object.id)) continue;
        if (object && object.url && object.url !== url) continue;
        if (object) host.querySelector<HTMLElement>(`[data-pdf-link-object="${object.id}"]`)?.remove();
        const bounds = rectToView(view.info, rect);
        const link = document.createElement("a"); link.className="linkHit mark";
        link.href=url ?? "#"; link.title=url ?? "Перейти к странице документа"; link.setAttribute("aria-label",link.title);
        link.style.left=`${bounds.x*view.zoom}px`;link.style.top=`${bounds.y*view.zoom}px`;link.style.width=`${bounds.w*view.zoom}px`;link.style.height=`${bounds.h*view.zoom}px`;
        link.addEventListener("click",event => { event.preventDefault(); if(currentDoc()?.id!==doc.id)return; if(url){openUrl(url);return;} void (async()=>{
          try { const destination = typeof annotation.dest === "string" ? await pdf.getDestination(annotation.dest) : annotation.dest;
            if (!Array.isArray(destination) || !destination.length) return toast("Адрес страницы не найден");
            const ref = destination[0]; const index = Number.isInteger(ref) ? ref : await pdf.getPageIndex(ref);
            const current=currentDoc(); if(!current || current.id!==doc.id)return;
            const target=targetPageIndex(current.snapshot.render,current.snapshot.view.pages.map(p=>p.id),spec.key,index);
            if(target<0) return toast("Целевая страница недоступна"); goPage(doc.id,target,true);
          } catch { toast("Не удалось открыть ссылку"); }
        })(); });
        host.append(link);
      } else if (annotation.subtype !== "Popup" && annotation.subtype !== "Widget" && annotation.contentsObj?.str?.trim()) {
        if (annotation.subtype === "Text" && (overlaps("note") || staleAnnotation("note", rect, history, current))) continue;
        const button=document.createElement("button");button.type="button";button.className="noteIcon";button.title="Комментарий";button.setAttribute("aria-label","Открыть комментарий");
        const at=viewPoint(view,rect.x,rect.y);button.style.left=`${at.x*view.zoom}px`;button.style.top=`${at.y*view.zoom}px`;button.innerHTML=icon("message-square",13);
        const content=annotation.contentsObj.str;const title=annotation.titleObj?.str?.trim();
        button.addEventListener("click",()=>window.alert(title ? `${title}\n\n${content}` : content));host.append(button);
      }
    }
    if (view.controls === host && view.controlsKey === key) host.dataset.pdfAnnotationsReady = "true";
  } catch (error) {
    if (view.controls === host && view.controlsKey === key) { host.dataset.pdfAnnotationsReady = "true"; console.warn("[fude] annotations", error); }
  }
}

/** Top-left corner of an object in view units. */
function viewPoint(view: PageView, x: number, y: number): { x: number; y: number } {
  const page = view.info;
  switch (((page.rotation % 360) + 360) % 360) {
    case 90:
      return { x: page.height - y, y: x };
    case 180:
      return { x: page.width - x, y: page.height - y };
    case 270:
      return { x: y, y: page.width - x };
    default:
      return { x, y };
  }
}
