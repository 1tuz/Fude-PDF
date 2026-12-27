// PDF.js documents for the viewer. The application never hands the original file to
// PDF.js: it shows the copy the engine made for it (`base:<version>`) and the copies of
// merged source files (`source:<n>`), both without encryption.
import * as pdfjs from "pdfjs-dist";
import type { PDFDocumentProxy, PDFPageProxy, RenderTask } from "pdfjs-dist/types/src/display/api";
import workerUrl from "pdfjs-dist/build/pdf.worker.mjs?url";

pdfjs.GlobalWorkerOptions.workerSrc = workerUrl;

export const SHOW_FORMS_SEPARATELY = 2; // AnnotationMode.ENABLE_FORMS: appearances of common annotations are painted, widgets are left to the interface

export interface PdfSpec {
  /** Document key: `base:<version>` or `source:<n>`. */
  key: string;
  /** 0-based page index in that document. */
  index: number;
  /** Absolute rotation of the page as displayed: 0, 90, 180 or 270. */
  rotation: number;
  /** Points per page unit (`/UserUnit`). */
  unit: number;
  /** `[x y w h]` of the shown part in page units, from the top-left of the page. */
  crop: [number, number, number, number];
}

export type Cancel = { cancelled: boolean };

export class PdfDocs {
  private docs = new Map<string, Promise<PDFDocumentProxy>>();
  private tasks = new Map<string, pdfjs.PDFDocumentLoadingTask>();

  load(key: string, bytes: Uint8Array, password?: string): Promise<PDFDocumentProxy> {
    const existing = this.docs.get(key);
    if (existing) return existing;
    const family = key.split(":")[0];
    for (const other of Array.from(this.docs.keys())) {
      if (family === "base" && other !== key && other.startsWith(`${family}:`)) this.drop(other);
    }
    const task = pdfjs.getDocument({
      data: new Uint8Array(bytes),
      password,
      cMapUrl: new URL("./pdfjs/cmaps/", document.baseURI).href,
      cMapPacked: true,
      standardFontDataUrl: new URL("./pdfjs/standard_fonts/", document.baseURI).href,
      wasmUrl: new URL("./pdfjs/wasm/", document.baseURI).href,
      enableXfa: false,
      stopAtErrors: false,
    });
    const promise = task.promise;
    this.docs.set(key, promise);
    this.tasks.set(key, task);
    promise.catch(() => {
      if (this.tasks.get(key) === task) { this.docs.delete(key); this.tasks.delete(key); }
    });
    return promise;
  }

  /** Forgets a document; its loading task is destroyed. */
  drop(key: string): void {
    this.docs.delete(key);
    void this.tasks.get(key)?.destroy().catch(error => console.warn("[fude] PDF.js cleanup", error));
    this.tasks.delete(key);
  }

  /** Page `index` of a document that `load` has received before. */
  async page(key: string, index: number): Promise<PDFPageProxy> {
    const loading = this.docs.get(key);
    if (!loading) throw new Error(`document ${key} is not loaded`);
    return (await loading).getPage(index + 1);
  }

  dispose(): void {
    for (const key of Array.from(this.tasks.keys())) this.drop(key);
  }
}

function wholePage(spec: PdfSpec, page: PDFPageProxy): boolean {
  const [x0, y0, x1, y1] = page.view;
  return Math.abs(spec.crop[0]) < 0.01 && Math.abs(spec.crop[1]) < 0.01 && Math.abs(spec.crop[2] * spec.unit - (x1 - x0)) < 0.6 && Math.abs(spec.crop[3] * spec.unit - (y1 - y0)) < 0.6;
}

/** CSS size of the page as displayed. */
export function viewSizeOf(spec: PdfSpec, page: PDFPageProxy, zoom: number): { w: number; h: number } {
  const w = spec.crop[2] * zoom;
  const h = spec.crop[3] * zoom;
  return spec.rotation % 180 === 0 ? { w, h } : { w: h, h: w };
}

/** The crop rectangle of a split page inside the full rotated page, in CSS pixels. */
function cropInViewport(spec: PdfSpec, page: PDFPageProxy, zoom: number): { x: number; y: number; w: number; h: number } {
  const [x0, y0, x1, y1] = page.view;
  const fullW = ((x1 - x0) / spec.unit) * zoom;
  const fullH = ((y1 - y0) / spec.unit) * zoom;
  const [cx, cy, cw, ch] = [spec.crop[0] * zoom, spec.crop[1] * zoom, spec.crop[2] * zoom, spec.crop[3] * zoom];
  switch (((spec.rotation % 360) + 360) % 360) {
    case 90:
      return { x: fullH - (cy + ch), y: cx, w: ch, h: cw };
    case 180:
      return { x: fullW - (cx + cw), y: fullH - (cy + ch), w: cw, h: ch };
    case 270:
      return { x: cy, y: fullW - (cx + cw), w: ch, h: cw };
    default:
      return { x: cx, y: cy, w: cw, h: ch };
  }
}

/**
 * Paints the page into `canvas` (whose backing store must already have the size
 * `size × dpr`). Resolves when done, or with `false` when `cancel` was set meanwhile.
 */
export async function paintPage(docs: PdfDocs, spec: PdfSpec, zoom: number, dpr: number, canvas: HTMLCanvasElement, size: { w: number; h: number }, cancel: Cancel): Promise<boolean> {
  const page = await docs.page(spec.key, spec.index);
  if (cancel.cancelled) return false;
  const viewport = page.getViewport({ scale: zoom / (spec.unit * page.userUnit), rotation: spec.rotation });
  const context = canvas.getContext("2d")!;
  const transform = dpr !== 1 ? [dpr, 0, 0, dpr, 0, 0] : undefined;
  if (wholePage(spec, page)) {
    const task: RenderTask = page.render({ canvas, canvasContext: context, viewport, transform, annotationMode: SHOW_FORMS_SEPARATELY });
    try {
      await task.promise;
    } catch (error) {
      if (cancel.cancelled || (error as { name?: string })?.name === "RenderingCancelledException") return false;
      throw error;
    }
    return !cancel.cancelled;
  }
  // Part of a page (after "split"): paint the whole page aside and copy the part.
  const full = document.createElement("canvas");
  full.width = Math.max(1, Math.round(viewport.width * dpr));
  full.height = Math.max(1, Math.round(viewport.height * dpr));
  const fullContext = full.getContext("2d")!;
  const task: RenderTask = page.render({ canvas: full, canvasContext: fullContext, viewport, transform, annotationMode: SHOW_FORMS_SEPARATELY });
  try {
    await task.promise;
  } catch (error) {
    if (cancel.cancelled || (error as { name?: string })?.name === "RenderingCancelledException") return false;
    throw error;
  }
  if (cancel.cancelled) return false;
  const part = cropInViewport(spec, page, zoom);
  context.clearRect(0, 0, canvas.width, canvas.height);
  context.drawImage(full, part.x * dpr, part.y * dpr, part.w * dpr, part.h * dpr, 0, 0, size.w * dpr, size.h * dpr);
  full.width = 0;
  full.height = 0;
  return true;
}

/** A page as a bitmap, for image export and thumbnails of the application. */
export async function renderBitmap(docs: PdfDocs, spec: PdfSpec, zoom: number, cancel: Cancel): Promise<{ canvas: HTMLCanvasElement; width: number; height: number } | null> {
  const page = await docs.page(spec.key, spec.index);
  if (cancel.cancelled) return null;
  const size = viewSizeOf(spec, page, zoom);
  const canvas = document.createElement("canvas");
  const dpr = 1;
  canvas.width = Math.max(1, Math.round(size.w * dpr));
  canvas.height = Math.max(1, Math.round(size.h * dpr));
  const ok = await paintPage(docs, spec, zoom, dpr, canvas, size, cancel);
  if (!ok) return null;
  return { canvas, width: canvas.width, height: canvas.height };
}

/**
 * Paints the page into the canvas behind `context`, scaled to fit `width` × `height`
 * CSS pixels (page thumbnails). The backing store may be larger for sharper output.
 */
export async function drawThumbnail(docs: PdfDocs, spec: PdfSpec, width: number, height: number, context: CanvasRenderingContext2D, cancel: Cancel): Promise<boolean> {
  const page = await docs.page(spec.key, spec.index);
  if (cancel.cancelled) return false;
  const zoom = Math.min(width / spec.crop[2], height / spec.crop[3]);
  const canvas = context.canvas;
  const dpr = canvas.width / Math.max(1, Math.round(spec.crop[2] * zoom));
  return paintPage(docs, spec, zoom, dpr, canvas, { w: canvas.width / dpr, h: canvas.height / dpr }, cancel);
}

// ----- documents shown in dialogs -----------------------------------------------------------------

export interface SidePage {
  rotation: number;
  /** Size as displayed, in points. */
  width: number;
  height: number;
}

export interface SideDocument {
  key: string;
  pages: SidePage[];
}

/** Documents opened by dialogs (merge, compare); they are not the document being edited. */
const sideDocs = new PdfDocs();
let sideCounter = 0;

/** Opens PDF bytes for showing in a dialog and reads the sizes of its pages. */
export async function openSide(bytes: Uint8Array, password?: string, maxPages = Infinity): Promise<SideDocument> {
  const key = `side:${++sideCounter}`;
  try {
    const document = await sideDocs.load(key, bytes, password);
    const pages: SidePage[] = [];
    for (let index = 1; index <= Math.min(document.numPages, maxPages); index++) {
      const viewport = (await document.getPage(index)).getViewport({ scale: 1 });
      pages.push({ width: viewport.width, height: viewport.height, rotation: viewport.rotation });
    }
    return { key, pages };
  } catch (error) {
    sideDocs.drop(key);
    throw error;
  }
}

/** Thumbnail of a page of a side document, `width` CSS pixels wide (backing store ×2). */
export async function sideThumbnail(side: SideDocument, index: number, width: number): Promise<HTMLCanvasElement | null> {
  const page = side.pages[index];
  if (!page) return null;
  const pdfPage = await sideDocs.page(side.key, index);
  const viewport = pdfPage.getViewport({ scale: 2 * width / page.width });
  const canvas = document.createElement("canvas");
  canvas.width = Math.max(1, Math.round(viewport.width));
  canvas.height = Math.max(1, Math.round(viewport.height));
  await pdfPage.render({canvas, viewport}).promise;
  return canvas;
}

export function closeSide(side: SideDocument): void {
  sideDocs.drop(side.key);
}
