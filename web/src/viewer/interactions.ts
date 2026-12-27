// Pointer, wheel and keyboard control of the viewer: selecting, moving and resizing
// objects, marking text, drawing, panning and zooming. Every finished gesture is one
// command; while it lasts the object is only previewed on the overlay.
import type { Glyph, Overlay, Rect } from "../engine/types";
import { addImage, applyOp, currentDoc, glyphsFor, placedFor, redo, runtime, select, store, toast, undo, updateDoc } from "../state/actions";
import { objectsOf, type DocState } from "../state/store";
import { isDialogOpen } from "../ui/dialog";
import { runAction } from "../features/registry";
import { clamp } from "../ui/dom";
import { deltaViewToPage, frameOf, insideFrame, rectsIntersect, rubberRect, viewToPage, type Vec } from "./geometry";
import type { PageInfo } from "../engine/types";
import type { PageView } from "./pageview";
import type { Viewer } from "./viewer";

export interface InteractionHooks {
  /** New text at a point of the page. */
  openText?: (doc: DocState, pageId: number, x: number, y: number, objectId?: number) => void;
  /** Change the existing text a glyph belongs to. */
  editText?: (doc: DocState, pageId: number, glyph: Glyph) => void;
  openNote?: (doc: DocState, pageId: number, x: number, y: number, objectId?: number) => void;
  openLink?: (doc: DocState, pageId: number, rect: Rect) => void;
  placeImage?: (doc: DocState, pageId: number, x: number, y: number) => void;
  addField?: (doc: DocState, pageId: number, rect: Rect) => void;
  addRedaction?: (doc: DocState, pageId: number, rect: Rect) => void;
  /** Kind of the shape the toolbar offers. */
  shapeKind?: () => "square" | "circle";
  /** Field type of the form tool, or `null` outside the form constructor. */
  fieldType?: () => string | null;
}

export const hooks: InteractionHooks = {};

type Corner = [number, number];

type WithPage = { view: PageView };
type Drag = WithPage & { object: Overlay; start: Overlay; px: number; py: number };

type Gesture =
  | { kind: "pan"; x: number; y: number; left: number; top: number }
  | { kind: "pinch"; distance: number; zoom: number; anchor: { view: PageView; point: Vec } }
  | (Drag & { kind: "move"; wasSelected: boolean })
  | (Drag & { kind: "resize"; corner: Corner })
  | (WithPage & { kind: "rubber"; start: Vec; tool: string; indices: number[] })
  | (WithPage & { kind: "ink"; lines: number[][][]; last: Vec })
  | (WithPage & { kind: "draw"; start: Vec; tool: string })
  | (WithPage & { kind: "tap"; point: Vec; tool: string });

const pointers = new Map<number, { x: number; y: number }>();
let gesture: Gesture | null = null;
let spaceHeld = false;
let lastTap: { pageId: number; objectId: number; time: number } | null = null;
let clipboard: { objects: Overlay[]; docId: number; images: Map<number, {bytes: Uint8Array; name: string}> } | null = null;
let layoutTimer = 0;
let viewer: Viewer;

export function copyObjects(objects: Overlay[]): void {
  const doc = currentDoc();
  if (!doc) return;
  const images = new Map<number, {bytes: Uint8Array; name: string}>();
  for (const {kind, src} of objects) {
    if (kind !== "image" || src === undefined) continue;
    const image = runtime(doc.id).images.get(src);
    if (image) images.set(src, {bytes: image.bytes, name: image.name});
  }
  clipboard = { docId: doc.id, images, objects: objects.map((object) => ({ ...object })) };
  toast(objects.length === 1 ? "Объект скопирован" : `Скопировано объектов: ${objects.length}`);
}

/** Puts the copied objects on a page, a little to the right and down. */
export async function pasteObjects(pageId: number, shift = 12): Promise<boolean> {
  const doc = currentDoc();
  if (!doc || !clipboard) return Promise.resolve(false);
  const page = doc.snapshot.view.pages.find((item) => item.id === pageId);
  if (!page) return Promise.resolve(false);
  const source = clipboard;
  const objects = source.objects.map((object) => ({ ...object, id: 0, x: Math.max(0, Math.min(page.width - object.w, object.x + shift)), y: Math.max(0, Math.min(page.height - object.h, object.y + shift / 2)) }));
  // Image indices belong to a single document, including imported signatures.
  if (source.docId !== doc.id) {
    const indices = new Map<number, number>();
    for (const object of objects) {
      if (object.kind !== "image" || object.src === undefined) continue;
      const image = source.images.get(object.src);
      if (!image) { toast("Изображение недоступно для вставки"); return false; }
      const index = indices.get(object.src) ?? await addImage(doc.id, image.bytes, image.name);
      if (index === null || currentDoc()?.id !== doc.id) return false;
      indices.set(object.src, index);
      object.src = index;
    }
  }
  return applyOp(doc.id, { op: "addObjects", args: { pageId, objects } }).then((result) => {
    const created = result?.change.created ?? [];
    if (created.length) select(doc.id, { kind: "object", pageId, objectId: created[0] });
    return !!result;
  });
}

/** Text of the selected glyphs, one line per baseline. */
export function selectedText(doc: DocState): string {
  const selection = doc.selection;
  if (!selection || selection.kind !== "text") return "";
  const glyphs = runtime(doc.id).glyphs.get(selection.pageId)?.glyphs ?? [];
  const chosen = selection.glyphs.filter((index) => index < glyphs.length).sort((a, b) => a - b);
  let text = "";
  let baseline = NaN;
  let right = NaN;
  for (const index of chosen) {
    const glyph = glyphs[index];
    if (Number.isNaN(baseline)) {
      baseline = glyph.bottom;
    } else if (Math.abs(glyph.bottom - baseline) > glyph.size * 0.6) {
      text += "\n";
      baseline = glyph.bottom;
      right = NaN;
    } else if (!Number.isNaN(right) && glyph.x - right > glyph.size * 0.25) {
      text += " ";
    }
    text += glyph.ch;
    right = glyph.right;
  }
  return text;
}

export function glyphRect(glyph: Glyph): Rect {
  return { x: glyph.x, y: glyph.top, w: Math.max(0, glyph.right - glyph.x), h: Math.max(0, glyph.bottom - glyph.top + glyph.size * 0.22) };
}

/** Keeps the object on the page without changing its size. */
export function keepOnPage(page: Pick<PageInfo, "width" | "height">, object: Overlay): Overlay {
  return { ...object, x: Math.max(0, Math.min(page.width - object.w, object.x)), y: Math.max(0, Math.min(page.height - object.h, object.y)) };
}

function hitObject(doc: DocState, view: PageView, point: Vec): Overlay | null {
  const objects = objectsOf(doc, view.info.id);
  for (let index = objects.length - 1; index >= 0; index--) {
    const object = objects[index];
    const slack = object.kind === "ink" || object.kind === "highlight" || object.kind === "underline" || object.kind === "strikeOut" ? 2 : 0;
    if (insideFrame(frameOf(view.info, object), point.x, point.y, slack)) return object;
  }
  return null;
}

function pageUnder(target: EventTarget | null): PageView | null {
  const node = target instanceof Element ? target.closest<HTMLElement>(".page") : null;
  return node ? (viewer.views[Number(node.dataset.page)] ?? null) : null;
}

function isTyping(target: EventTarget | null): boolean {
  return target instanceof HTMLInputElement || target instanceof HTMLTextAreaElement || target instanceof HTMLSelectElement || (target instanceof HTMLElement && target.isContentEditable);
}

export function activeGesture(): Gesture | null {
  return gesture;
}

/** Aborts the gesture in progress and restores what it was changing. */
export function cancelGesture(): boolean {
  if (!gesture) return false;
  const doc = currentDoc();
  if (doc) viewer.setPreview(null);
  gesture = null;
  pointers.clear();
  viewer.container.classList.remove("panning");
  return true;
}

export function attachInteractions(instance: Viewer): void {
  viewer = instance;
  const container = instance.container;

  const startPan = (event: PointerEvent) => {
    gesture = { kind: "pan", x: event.clientX, y: event.clientY, left: container.scrollLeft, top: container.scrollTop };
    container.classList.add("panning");
    container.setPointerCapture(event.pointerId);
  };

  const release = (): void => {
    const doc = currentDoc();
    if (doc && gesture?.kind === "rubber" && (gesture.tool === "pointer" || gesture.tool === "select")) {
      if (gesture.indices.length) select(doc.id, { kind: "text", pageId: gesture.view.info.id, glyphs: gesture.indices });
      else if (!store.get().dialog) select(doc.id, null);
      viewer.setMarks(gesture.view.info.id, []);
    }
    viewer.setPreview(null);
    gesture = null;
    container.classList.remove("panning");
  };

  /** Writes the result of a move or resize as one command. */
  const commit = (drag: Drag): void => {
    const doc = currentDoc();
    if (!doc) return;
    const object = drag.object;
    const pageId = drag.view.info.id;
    const changed = ["x", "y", "w", "h", "size"].some((key) => object[key as keyof Overlay] !== drag.start[key as keyof Overlay]);
    if (!changed) return;
    if (object.kind !== "text") {
      void applyOp(doc.id, { op: "updateObject", args: { pageId, object } });
      return;
    }
    // The height of a text box follows the lines the writer lays out.
    void runtime(doc.id)
      .client.layoutText({ text: object.text ?? "", font: object.font, size: object.size ?? 12, bold: object.bold, tracking: object.tracking ?? 0, lineHeight: object.lineHeight }, object.w)
      .then((layout) => applyOp(doc.id, { op: "updateObject", args: { pageId, object: { ...object, h: Math.max(1, layout.height) } } }))
      .catch(() => applyOp(doc.id, { op: "updateObject", args: { pageId, object } }));
  };

  const addAndSelect = (doc: DocState, pageId: number, objects: Overlay[], pointer = false): void => {
    void applyOp(doc.id, { op: "addObjects", args: { pageId, objects } }).then((result) => {
      const created = result?.change.created ?? [];
      if (created.length) select(doc.id, { kind: "object", pageId, objectId: created[0] });
      if (pointer) updateDoc(doc.id, (item) => ({ ...item, tool: "pointer" }));
    });
  };

  // ----- pointer -----------------------------------------------------------------------

  container.addEventListener("pointerdown", (event: PointerEvent) => {
    const doc = currentDoc();
    if (!doc || isDialogOpen()) return;
    pointers.set(event.pointerId, { x: event.clientX, y: event.clientY });
    if (pointers.size === 2) {
      // A second finger turns any drag into a pinch.
      if (gesture && ["move", "pan", "rubber", "tap", "draw"].includes(gesture.kind)) release();
      const [a, b] = Array.from(pointers.values());
      const view = pageUnder(event.target) ?? viewer.views[doc.page];
      if (view) {
        gesture = { kind: "pinch", distance: Math.hypot(a.x - b.x, a.y - b.y), zoom: viewer.zoom, anchor: { view, point: view.point((a.x + b.x) / 2, (a.y + b.y) / 2) } };
        container.setPointerCapture(event.pointerId);
      }
      return;
    }
    if (event.button !== 0 && event.button !== 1) return;
    if (event.button === 1 || doc.tool === "hand" || spaceHeld) {
      startPan(event);
      return;
    }
    const target = event.target as HTMLElement;
    const handle = target.closest<HTMLElement>(".selFrame b[data-corner]");
    const pad = target.closest<HTMLElement>(".selFrame .pad");
    const view = pageUnder(target);
    if (!view) {
      if (!handle && !pad) select(doc.id, null);
      return;
    }
    if (!handle && !pad && target.closest(".fieldBox, .noteIcon, .linkHit, a, input, select, textarea")) return;
    const point = view.point(event.clientX, event.clientY);
    const selection = doc.selection;
    const selected = selection?.kind === "object" ? (objectsOf(doc, selection.pageId).find((item) => item.id === selection.objectId) ?? null) : null;
    if (selected && selection?.kind === "object" && selection.pageId !== view.info.id) {
      select(doc.id, null);
    } else if (handle && selected) {
      const [u, v] = handle.dataset.corner!.split(",").map(Number);
      gesture = { kind: "resize", view, object: { ...selected }, start: { ...selected }, corner: [u, v], px: event.clientX, py: event.clientY };
      container.setPointerCapture(event.pointerId);
      return;
    } else if (pad && selected) {
      gesture = { kind: "move", view, object: { ...selected }, start: { ...selected }, px: event.clientX, py: event.clientY, wasSelected: true };
      container.setPointerCapture(event.pointerId);
      return;
    }
    container.setPointerCapture(event.pointerId);
    void glyphsFor(doc.id, view.info.id);

    switch (doc.tool) {
      case "pointer": {
        const object = hitObject(doc, view, point);
        if (object) {
          const wasSelected = selection?.kind === "object" && selection.objectId === object.id;
          select(doc.id, { kind: "object", pageId: view.info.id, objectId: object.id });
          gesture = { kind: "move", view, object: { ...object }, start: { ...object }, px: event.clientX, py: event.clientY, wasSelected };
          return;
        }
        gesture = { kind: "rubber", view, start: point, tool: "pointer", indices: [] };
        void placedFor(doc.id, view.info.id)
          .then((images) => {
            const current = gesture;
            if (!current || current.kind !== "rubber" || current.view !== view) return;
            const page = viewToPage(view.info, point.x, point.y);
            const hit = images.find((image) => page.x >= image.x && page.x <= image.x + image.w && page.y >= image.y && page.y <= image.y + image.h);
            if (hit) {
              select(doc.id, { kind: "image", pageId: view.info.id, xobject: hit.xobject, occurrence: hit.occurrence });
              release();
            }
          })
          .catch(() => undefined);
        return;
      }
      case "highlight":
      case "underline":
      case "strikeOut":
      case "redact":
      case "select":
        gesture = { kind: "rubber", view, start: point, tool: doc.tool, indices: [] };
        return;
      case "ink": {
        const page = viewToPage(view.info, point.x, point.y);
        gesture = { kind: "ink", view, lines: [[[page.x, page.y]]], last: point };
        return;
      }
      case "shape":
      case "link":
        gesture = { kind: "draw", view, start: point, tool: doc.mode === "forms" && hooks.fieldType?.() ? "field" : doc.tool };
        return;
      default:
        gesture = { kind: "tap", view, point, tool: doc.tool };
        return;
    }
  });

  container.addEventListener("pointermove", (event: PointerEvent) => {
    const doc = currentDoc();
    if (!doc) return;
    if (pointers.has(event.pointerId)) pointers.set(event.pointerId, { x: event.clientX, y: event.clientY });
    if (!gesture) {
      if (event.pointerType === "mouse" && doc.tool === "pointer" && !isDialogOpen()) {
        const view = pageUnder(event.target);
        const object = view ? hitObject(doc, view, view.point(event.clientX, event.clientY)) : null;
        viewer.setHovered(object && view ? { pageId: view.info.id, objectId: object.id } : null);
      }
      return;
    }
    if (gesture.kind === "pinch") {
      if (pointers.size < 2) return;
      const [a, b] = Array.from(pointers.values());
      const distance = Math.hypot(a.x - b.x, a.y - b.y);
      zoomAround(gesture.anchor.view, gesture.anchor.point, clamp(gesture.zoom * (distance / Math.max(1, gesture.distance)), 0.1, 8));
      return;
    }
    if (gesture.kind === "pan") {
      container.scrollLeft = gesture.left - (event.clientX - gesture.x);
      container.scrollTop = gesture.top - (event.clientY - gesture.y);
      return;
    }
    const view = gesture.view;
    const point = view.point(event.clientX, event.clientY);
    const pageId = view.info.id;

    if (gesture.kind === "move" || gesture.kind === "resize") {
      const delta = deltaViewToPage(view.info, (event.clientX - gesture.px) / viewer.zoom, (event.clientY - gesture.py) / viewer.zoom);
      if (gesture.kind === "move") {
        gesture.object = keepOnPage(view.info, { ...gesture.start, x: Math.round(gesture.start.x + delta.x), y: Math.round(gesture.start.y + delta.y) });
      } else {
        gesture.object = keepOnPage(view.info, resized(gesture.start, gesture.corner, delta, view.info));
      }
      viewer.setPreview({ pageId, overrides: new Map([[gesture.object.id, gesture.object]]) });
      if (gesture.kind === "resize" && gesture.object.kind === "text") {
        window.clearTimeout(layoutTimer);
        const object = gesture.object;
        layoutTimer = window.setTimeout(() => {
          if (gesture?.kind !== "resize" || gesture.object !== object) return;
          void runtime(doc.id)
            .client.layoutText({ text: object.text ?? "", font: object.font, size: object.size ?? 12, bold: object.bold, tracking: object.tracking ?? 0, lineHeight: object.lineHeight }, object.w)
            .then((layout) => {
              if (gesture?.kind !== "resize" || gesture.object !== object) return;
              updateDoc(doc.id, (item) => ({ ...item, layouts: { ...item.layouts, [pageId]: { ...item.layouts[String(pageId)], [object.id]: layout } } }));
              viewer.invalidate();
              viewer.request();
            });
        }, 90);
      }
      return;
    }
    if (gesture.kind === "rubber") {
      const rect = rubberRect(gesture.start, point);
      const pageRect = viewToPageRect(view.info, rect);
      if (gesture.tool === "pointer" || gesture.tool === "select") {
        const glyphs = runtime(doc.id).glyphs.get(pageId)?.glyphs ?? [];
        const indices: number[] = [];
        const marks: { rect: Rect; kind: "select" }[] = [];
        for (const [index, glyph] of glyphs.entries()) {
          if (glyph.hidden) continue;
          const box = glyphRect(glyph);
          if (rectsIntersect(box, pageRect)) {
            indices.push(index);
            marks.push({ rect: box, kind: "select" });
          }
        }
        gesture.indices = indices;
        viewer.setMarks(pageId, marks);
        viewer.setPreview({ pageId, rubber: rect });
      } else if (gesture.tool === "redact") {
        viewer.setPreview({ pageId, rubber: rect });
      } else {
        viewer.setPreview({ pageId, rubber: rect, extra: markupFromGlyphs(gesture.tool, runtime(doc.id).glyphs.get(pageId)?.glyphs ?? [], pageRect) });
      }
      return;
    }
    if (gesture.kind === "ink") {
      const last = viewToPage(view.info, gesture.last.x, gesture.last.y);
      const page = viewToPage(view.info, point.x, point.y);
      if (Math.hypot(page.x - last.x, page.y - last.y) >= 0.75) {
        gesture.lines[gesture.lines.length - 1].push([page.x, page.y]);
        gesture.last = point;
        viewer.setPreview({ pageId, extra: [inkObject(gesture.lines)] });
      }
      return;
    }
    if (gesture.kind === "draw") {
      const rect = viewToPageRect(view.info, rubberRect(gesture.start, point));
      const frame = frameOf(view.info, { x: rect.x, y: rect.y, w: Math.max(rect.w, 1), h: Math.max(rect.h, 1), angle: 0 });
      viewer.setPreview({ pageId, ghost: frame });
    }
  });

  const end = (event: PointerEvent, cancelled: boolean): void => {
    pointers.delete(event.pointerId);
    const doc = currentDoc();
    if (!doc || !gesture) return;
    if (gesture.kind === "pinch" || gesture.kind === "pan") {
      gesture = null;
      container.classList.remove("panning");
      return;
    }
    const view = gesture.view;
    const pageId = view.info.id;
    if (cancelled) {
      release();
      return;
    }
    switch (gesture.kind) {
      case "move": {
        const moved = gesture.object.x !== gesture.start.x || gesture.object.y !== gesture.start.y;
        if (moved) commit(gesture);
        else if (gesture.wasSelected) tap(doc, view, gesture.object);
        break;
      }
      case "resize":
        commit(gesture);
        break;
      case "rubber": {
        if (gesture.tool === "pointer" || gesture.tool === "select") {
          release();
          return;
        }
        const rect = viewToPageRect(view.info, rubberRect(gesture.start, view.point(event.clientX, event.clientY)));
        if (rect.w <= 2 || rect.h <= 2) break;
        if (gesture.tool === "redact") {
          hooks.addRedaction?.(doc, pageId, rect);
        } else {
          const objects = markupFromGlyphs(gesture.tool, runtime(doc.id).glyphs.get(pageId)?.glyphs ?? [], rect);
          if (objects.length) addAndSelect(doc, pageId, objects);
          else toast("Проведите по тексту, чтобы отметить его");
        }
        break;
      }
      case "ink":
        addAndSelect(doc, pageId, [inkObject(gesture.lines)]);
        break;
      case "draw": {
        const rect = viewToPageRect(view.info, rubberRect(gesture.start, view.point(event.clientX, event.clientY)));
        if (rect.w < 4 || rect.h < 4) break;
        if (gesture.tool === "field") hooks.addField?.(doc, pageId, rect);
        else if (gesture.tool === "link") hooks.openLink?.(doc, pageId, rect);
        else {
          const kind = hooks.shapeKind?.() ?? "square";
          addAndSelect(doc, pageId, [{ id: 0, kind, x: rect.x, y: rect.y, w: rect.w, h: rect.h, fill: "none", stroke: "#6741df", strokeWidth: 2, opacity: 100, angle: 0 }], true);
        }
        break;
      }
      case "tap": {
        const page = viewToPage(view.info, gesture.point.x, gesture.point.y);
        if (gesture.tool === "text") hooks.openText?.(doc, pageId, page.x, page.y);
        else if (gesture.tool === "note") hooks.openNote?.(doc, pageId, page.x, page.y);
        else if (gesture.tool === "image") hooks.placeImage?.(doc, pageId, page.x, page.y);
        break;
      }
      default:
        break;
    }
    release();
  };

  container.addEventListener("pointerup", (event) => end(event, false));
  container.addEventListener("pointercancel", (event) => end(event, true));

  container.addEventListener("dblclick", (event: MouseEvent) => {
    const doc = currentDoc();
    if (!doc || isDialogOpen()) return;
    const view = pageUnder(event.target);
    if (!view) return;
    const point = view.point(event.clientX, event.clientY);
    const object = hitObject(doc, view, point);
    if (object) {
      if (object.kind === "text") hooks.openText?.(doc, view.info.id, object.x, object.y, object.id);
      else if (object.kind === "note") hooks.openNote?.(doc, view.info.id, object.x, object.y, object.id);
      return;
    }
    const page = viewToPage(view.info, point.x, point.y);
    void glyphsFor(doc.id, view.info.id).then((glyphs) => {
      const glyph = [...glyphs].reverse().find((item) => {
        if (item.hidden) return false;
        const box = glyphRect(item);
        return page.x >= box.x - 1 && page.x <= box.x + box.w + 1 && page.y >= box.y && page.y <= box.y + box.h;
      });
      if (glyph) hooks.editText?.(doc, view.info.id, glyph);
    });
  });

  // ----- wheel and keyboard -----------------------------------------------------------

  container.addEventListener(
    "wheel",
    (event) => {
      const doc = currentDoc();
      if (!doc || (!event.ctrlKey && !event.metaKey)) return;
      event.preventDefault();
      const view = pageUnder(event.target) ?? viewer.views[doc.page];
      if (!view) return;
      const factor = Math.exp(-event.deltaY * 0.0025);
      zoomAround(view, view.point(event.clientX, event.clientY), clamp(viewer.zoom * factor, 0.1, 8));
    },
    { passive: false },
  );

  window.addEventListener("keydown", (event) => {
    const doc = currentDoc();
    if (doc?.status !== "ready") return;
    if (event.code === "Space" && !isTyping(event.target) && !(event.target instanceof HTMLButtonElement)) {
      spaceHeld = true;
      container.classList.add("pan");
      if (document.activeElement === container || document.activeElement === document.body) event.preventDefault();
      return;
    }
    if (isDialogOpen() || isTyping(event.target)) return;
    const key = event.key.toLowerCase();
    const command = event.metaKey || event.ctrlKey;
    const selection = doc.selection;
    if (command && key === "z") {
      event.preventDefault();
      void (event.shiftKey ? redo(doc.id) : undo(doc.id));
      return;
    }
    if (command && key === "y") {
      event.preventDefault();
      void redo(doc.id);
      return;
    }
    if (command && key === "c") {
      if (selection?.kind === "text") {
        event.preventDefault();
        if (navigator.clipboard) void navigator.clipboard.writeText(selectedText(doc)).then(() => toast("Текст скопирован"), () => toast("Браузер запретил копирование"));
        else toast("Нет доступа к буферу обмена");
      } else if (selection?.kind === "object") {
        const object = objectsOf(doc, selection.pageId).find((item) => item.id === selection.objectId);
        if (object) {
          event.preventDefault();
          copyObjects([object]);
        }
      }
      return;
    }
    if (command && key === "f") {
      // «Найти и заменить» belongs to its feature; the keyboard reaches it through the registry.
      event.preventDefault();
      runAction("search", event, event.target instanceof HTMLElement ? event.target : document.body);
      return;
    }
    if (command && key === "p") {
      event.preventDefault();
      runAction("print", event, event.target instanceof HTMLElement ? event.target : document.body);
      return;
    }
    if (command && key === "v") {
      if (!clipboard) return;
      event.preventDefault();
      void pasteObjects(currentPageId(doc));
      return;
    }
    if ((event.key === "Delete" || event.key === "Backspace") && selection?.kind === "object") {
      event.preventDefault();
      void applyOp(doc.id, { op: "removeObjects", args: { pageId: selection.pageId, ids: [selection.objectId] } });
      return;
    }
    if (event.key === "Escape") {
      if (cancelGesture()) return;
      if (selection) select(doc.id, null);
      return;
    }
    if (selection?.kind === "object" && ["arrowdown", "arrowup", "arrowleft", "arrowright"].includes(key)) {
      const page = doc.snapshot.view.pages.find((item) => item.id === selection.pageId);
      const object = page ? objectsOf(doc, page.id).find((item) => item.id === selection.objectId) : null;
      if (!object || !page) return;
      event.preventDefault();
      const step = event.shiftKey ? 10 : 1;
      // Arrow keys follow the screen; the page may be turned.
      const delta = deltaViewToPage(page, (key === "arrowright" ? 1 : 0) - (key === "arrowleft" ? 1 : 0), (key === "arrowdown" ? 1 : 0) - (key === "arrowup" ? 1 : 0));
      void applyOp(doc.id, { op: "updateObject", args: { pageId: page.id, object: keepOnPage(page, { ...object, x: object.x + delta.x * step, y: object.y + delta.y * step }) } });
      return;
    }
    if (key === "arrowdown" || key === "pagedown") {
      event.preventDefault();
      scrollByPages(key === "pagedown" ? 1 : 0.85);
    } else if (key === "arrowup" || key === "pageup") {
      event.preventDefault();
      scrollByPages(key === "pageup" ? -1 : -0.85);
    } else if (key === "+" || key === "=") {
      event.preventDefault();
      stepZoom(1.2);
    } else if (key === "-") {
      event.preventDefault();
      stepZoom(1 / 1.2);
    } else if (key === "0" && !command) {
      event.preventDefault();
      fitZoom("fit");
    } else if (key === "1" && !command) {
      event.preventDefault();
      fitZoom("manual", 1);
    }
  });
  window.addEventListener("keyup", (event) => {
    if (event.code === "Space") {
      spaceHeld = false;
      container.classList.remove("pan");
    }
  });
}

function currentPageId(doc: DocState): number {
  return doc.snapshot.view.pages[doc.page]?.id ?? doc.snapshot.view.pages[0]?.id ?? 0;
}

/** A rectangle dragged in view space, as axis-aligned bounds in page space. */
function viewToPageRect(page: PageInfo, rect: Rect): Rect {
  const a = viewToPage(page, rect.x, rect.y);
  const b = viewToPage(page, rect.x + rect.w, rect.y + rect.h);
  const x = Math.min(a.x, b.x);
  const y = Math.min(a.y, b.y);
  return { x, y, w: Math.abs(b.x - a.x), h: Math.abs(b.y - a.y) };
}

/** Zooms to `zoom` keeping `point` (view units of `view`) where it is on the screen. */
function zoomAround(view: PageView, point: Vec, zoom: number): void {
  const doc = currentDoc();
  if (!doc) return;
  const before = viewer.zoom;
  const container = viewer.container;
  // Where the point is now, relative to the visible area.
  const screenX = view.slot.offsetLeft + point.x * before - container.scrollLeft;
  const screenY = view.slot.offsetTop + point.y * before - container.scrollTop;
  updateDoc(doc.id, (item) => ({ ...item, zoomMode: "manual", zoom }));
  viewer.zoom = zoom;
  viewer.request(true, zoom);
  container.scrollLeft = view.slot.offsetLeft + point.x * zoom - screenX;
  container.scrollTop = view.slot.offsetTop + point.y * zoom - screenY;
}

export function stepZoom(factor: number): void {
  const doc = currentDoc();
  if (!doc) return;
  const view = viewer.views[doc.page];
  if (!view) return;
  const size = { x: view.width / viewer.zoom, y: view.height / viewer.zoom };
  zoomAround(view, { x: size.x / 2, y: size.y / 2 }, clamp(viewer.zoom * factor, 0.1, 8));
}

export function fitZoom(mode: "fit" | "width" | "manual", value = 1): void {
  const doc = currentDoc();
  if (!doc) return;
  if (mode === "manual") {
    stepZoomTo(value);
    return;
  }
  const view = viewer.views[doc.page];
  if (view) {
    const size = { x: view.width / viewer.zoom, y: view.height / viewer.zoom };
    const top = view.slot.offsetTop + size.y * viewer.zoom / 2 - viewer.container.clientHeight / 2;
    updateDoc(doc.id, (item) => ({ ...item, zoomMode: mode }));
    viewer.request(true, viewer.zoomFor(doc, mode));
    viewer.container.scrollTop = top;
  } else updateDoc(doc.id, (item) => ({ ...item, zoomMode: mode }));
}

function stepZoomTo(value: number): void {
  const doc = currentDoc();
  const view = doc ? viewer.views[doc.page] : null;
  if (!doc || !view) return;
  const size = { x: view.width / viewer.zoom, y: view.height / viewer.zoom };
  zoomAround(view, { x: size.x / 2, y: size.y / 2 }, clamp(value, 0.1, 8));
}

function scrollByPages(pages: number): void {
  const doc = currentDoc();
  const view = doc ? viewer.views[doc.page] : null;
  if (!doc || !view) return;
  viewer.container.scrollTo({ top: view.slot.offsetTop - 20 + pages * viewer.container.clientHeight * 0.85, behavior: "smooth" });
}

/** Second tap on the same object opens it for editing. */
function tap(doc: DocState, view: PageView, object: Overlay): void {
  const now = performance.now();
  const twice = lastTap && lastTap.objectId === object.id && lastTap.pageId === view.info.id && now - lastTap.time < 420;
  lastTap = { pageId: view.info.id, objectId: object.id, time: now };
  if (!twice) return;
  lastTap = null;
  if (object.kind === "text") hooks.openText?.(doc, view.info.id, object.x, object.y, object.id);
  else if (object.kind === "note") hooks.openNote?.(doc, view.info.id, object.x, object.y, object.id);
}

/** New size of an object dragged by one corner; `start` is the object before the gesture. */
export function resized(start: Overlay, corner: Corner, delta: Vec, page: Pick<PageInfo, "width" | "height">): Overlay {
  const [u, v] = corner;
  const radians = ((start.angle ?? 0) * Math.PI) / 180;
  const cos = Math.cos(radians);
  const sin = Math.sin(radians);
  const w = start.w;
  const h = start.h;
  const dx = delta.x;
  const dy = delta.y;
  if (start.kind === "signature" || start.kind === "image") {
    // Corners keep the proportions, side handles change one side.
    const free = start.kind === "image";
    const minW = free ? 8 : 28;
    const minH = free ? 8 : 16;
    const dw = u * (dx * cos + dy * sin);
    const dh = v * (dy * cos - dx * sin);
    const round = (value: number) => (free ? Math.round(value * 10) / 10 : Math.round(value));
    let width = w;
    let height = h;
    if (u && v) {
      const factor = Math.min(page.width / w, page.height / h, Math.max(minW / w, minH / h, 1 + (dw * w + dh * h) / (w * w + h * h)));
      width = round(w * factor);
      height = round(h * factor);
    } else {
      width = round(Math.max(minW, Math.min(page.width, w + dw)));
      height = round(Math.max(minH, Math.min(page.height, h + dh)));
    }
    const gx = width - w;
    const gy = height - h;
    return { ...start, w: width, h: height, x: round(start.x + (u * gx * cos - v * gy * sin - gx) / 2), y: round(start.y + (u * gx * sin + v * gy * cos - gy) / 2) };
  }
  // Text and shapes scale as a whole; text keeps its box height derived from the size.
  const size = start.size ?? 0;
  const vx = u * w * cos - v * h * sin;
  const vy = u * w * sin + v * h * cos;
  const ratio = 1 + (dx * vx + dy * vy) / Math.max(1e-6, vx * vx + vy * vy);
  const factor = Math.min(page.width / w, page.height / h, size ? 180 / size : 10, Math.max(size ? 8 / size : 0, 0.2, ratio));
  const width = Math.max(1, Math.round(w * factor * 10) / 10);
  const next: Overlay = { ...start, w: width };
  if (size) next.size = Math.max(1, Math.round(size * factor * 10) / 10);
  next.h = Math.max(1, Math.round(h * factor * 10) / 10);
  next.x = Math.round((start.x + (width - w + (factor - 1) * vx) / 2) * 10) / 10;
  next.y = Math.round((start.y + (h - next.h + (factor - 1) * vy) / 2) * 10) / 10;
  return next;
}

/** A freehand stroke as an ink object: the frame encloses the pen width. */
export function inkObject(lines: number[][][]): Overlay {
  const width = 2.5;
  const margin = 1;
  const xs = lines.flat().map((point) => point[0]);
  const ys = lines.flat().map((point) => point[1]);
  const x = Math.min(...xs) - width / 2 - margin;
  const y = Math.min(...ys) - width / 2 - margin;
  const w = Math.max(...xs) - Math.min(...xs) + width + 2 * margin;
  const h = Math.max(...ys) - Math.min(...ys) + width + 2 * margin;
  return { id: 0, kind: "ink", x, y, w, h, lines: lines.map((line) => line.map(([px, py]) => [px - x, py - y])), width, color: "#142947", opacity: 100, angle: 0 };
}

/** Highlights, underlines or strike-outs over the text lines a rectangle touches. */
export function markupFromGlyphs(tool: string, glyphs: Glyph[], rect: Rect): Overlay[] {
  const touched = glyphs.filter((glyph) => !glyph.hidden && rectsIntersect(glyphRect(glyph), rect)).sort((a, b) => a.bottom - b.bottom || a.x - b.x);
  const rows: Glyph[][] = [];
  for (const glyph of touched) {
    const row = rows[rows.length - 1];
    if (row && Math.abs(row[0].bottom - glyph.bottom) <= glyph.size * 0.6) row.push(glyph);
    else rows.push([glyph]);
  }
  const kind = tool === "underline" || tool === "strikeOut" ? tool : "highlight";
  const round = (value: number) => Math.round(value * 10) / 10;
  return rows.map((row) => {
    const boxes = row.map(glyphRect);
    const left = Math.min(...boxes.map((box) => box.x));
    const right = Math.max(...boxes.map((box) => box.x + box.w));
    const top = Math.min(...boxes.map((box) => box.y));
    const bottom = Math.max(...boxes.map((box) => box.y + box.h));
    const thin = Math.min(3, Math.max(1, row[0].size * 0.08));
    return {
      id: 0,
      kind,
      x: round(left - 1),
      y: round(kind === "highlight" ? top : kind === "underline" ? bottom - thin : top + (bottom - top) / 2 - thin / 2),
      w: round(right - left + 2),
      h: round(kind === "highlight" ? bottom - top : thin),
      color: kind === "highlight" ? "#ffce17" : "#c44427",
      opacity: 100,
      angle: 0,
    } as Overlay;
  });
}
