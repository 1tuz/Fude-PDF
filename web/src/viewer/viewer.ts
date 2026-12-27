// The page viewer: a continuous scroll area with one slot per page. Pages near the
// viewport get canvases (page content from PDF.js, objects of the model from
// `overlay.ts`); far pages keep only their size. Interactions live in `interactions.ts`.
import type { Overlay, RenderInfo, Rect } from "../engine/types";
import { activeDoc, objectsOf, runtimeOf, type DocState, type DocRuntime } from "../state/store";
import { on, store, updateDoc } from "../state/actions";
import { byId, clamp } from "../ui/dom";
import { frameOf as frameOfPage, viewSize, type Frame } from "./geometry";
import { drawOverlay, type Mark } from "./overlay";
import { PageView, type FrameInfo, type PageUi } from "./pageview";
import { drawThumbnail, paintPage, PdfDocs, type PdfSpec } from "./pdfdocs";
import { renderControls } from "./controls";

const padding = () => window.innerWidth <= 600 ? 12 : window.innerWidth <= 810 ? 14 : 20;
const GAP = 22;
const MIN_ZOOM = 0.1;
const MAX_ZOOM = 8;

export interface SourceSpec {
  spec: PdfSpec | null;
  bytes: Uint8Array | null;
}

/** Where the viewer finds the pixels of a model page. */
export function specForPage(doc: DocState, runtime: DocRuntime, render: RenderInfo | undefined, rotation: number): SourceSpec {
  if (!render) return { spec: null, bytes: null };
  if (render.doc === 0) {
    return { spec: { key: `base:${doc.base?.version ?? 0}`, index: render.index, rotation, unit: render.unit, crop: render.crop }, bytes: doc.base?.bytes ?? null };
  }
  return { spec: { key: `source:${render.doc - 1}`, index: render.index, rotation, unit: render.unit, crop: render.crop }, bytes: runtime.sources.get(render.doc - 1) ?? null };
}

function pagesKey(doc: DocState): string {
  return doc.snapshot.view.pages.map((page) => `${page.id}:${page.rotation}:${page.width.toFixed(2)}x${page.height.toFixed(2)}`).join("|");
}

export class Viewer {
  readonly container = byId<HTMLDivElement>("view");
  readonly docs = new PdfDocs();
  views: PageView[] = [];
  docId: number | null = null;
  zoom = 1;
  /** Marks by page id: search hits, text selection, redaction regions. */
  marks = new Map<number, Mark[]>();
  hidden = new Set<string>();
  /** Objects shown in place of the model while a gesture lasts. */
  preview: { pageId: number; overrides?: Map<number, Overlay>; extra?: Overlay[]; ghost?: Frame | null; rubber?: Rect | null } | null = null;
  hovered: { pageId: number; objectId: number } | null = null;
  private observer: IntersectionObserver | null = null;
  private releases = new Map<number, number>();
  private frame = 0;
  version = 0;
  private keys = new Map<number, string>();
  private zoomMode = "";
  private scrollFrame = 0;
  private readonly loadSources = new Set<number>();
  private resize: ResizeObserver | null = null;
  /** Called after a frame in which the zoom changed. */
  onZoom: (() => void) | null = null;
  private lastZoom = 0;

  constructor() {
    this.observer =
      typeof IntersectionObserver === "function"
        ? new IntersectionObserver(
            (entries) => {
              for (const entry of entries) {
                const view = this.views[Number((entry.target as HTMLElement).dataset.page)];
                if (!view) continue;
                if (entry.isIntersecting) {
                  const timer = this.releases.get(view.info.id);
                  if (timer) window.clearTimeout(timer);
                  view.ensure();
                  this.request();
                } else {
                  this.releases.set(
                    view.info.id,
                    window.setTimeout(() => {
                      this.releases.delete(view.info.id);
                      view.release();
                    }, 6000),
                  );
                }
              }
            },
            { root: this.container, rootMargin: "1400px 0px" },
          )
        : null;
    this.container.addEventListener("scroll", this.onScroll, { passive: true });
    if (typeof ResizeObserver === "function") {
      this.resize = new ResizeObserver(() => this.request(true));
      this.resize.observe(this.container);
    } else {
      window.addEventListener("resize", () => this.request(true));
    }
    store.subscribe((state, previous) => this.sync(state, previous));
    on("goPage", ({ docId, index, smooth }) => {
      if (docId === this.docId) this.scrollTo(index, smooth);
    });
    on("zoomTo", ({ docId }) => {
      if (docId === this.docId) this.request(true);
    });
    on("redraw", ({ docId }) => {
      if (docId === this.docId) this.request();
    });
  }

  get doc(): DocState | null {
    return this.docId === null ? null : activeDoc(store.get());
  }

  // ----- state ---------------------------------------------------------------------------

  private sync(state = store.get(), previous = state): void {
    const doc = activeDoc(state);
    if (!doc || doc.status !== "ready" || doc.id !== state.active) {
      if (this.docId !== null) this.reset();
      return;
    }
    if (doc.id !== this.docId) {
      this.reset();
      this.docId = doc.id;
      this.build(doc);
      this.zoomMode = "";
      byId("welcome").hidden = true;
      this.container.hidden = false;
      const initialZoom = this.computeZoom(doc);
      for (const view of this.views) view.layout(initialZoom);
      this.container.scrollTop = doc.scroll;
    } else if (pagesKey(doc) !== this.keys.get(-1)) {
      this.rebuild(doc);
    }
    if (doc.zoomMode !== this.zoomMode) this.zoomMode = doc.zoomMode;
    const zoom = this.computeZoom(doc);
    this.request(true, zoom);
    this.version++;
  }

  private reset(): void {
    this.docs.dispose();
    for (const timer of this.releases.values()) window.clearTimeout(timer);
    this.releases.clear();
    this.observer?.disconnect();
    for (const view of this.views) {
      view.release();
      view.slot.remove();
    }
    this.views = [];
    this.keys.clear();
    this.marks.clear();
    this.preview = null;
    this.hovered = null;
    this.docId = null;
    this.loadSources.clear();
  }

  private build(doc: DocState): void {
    this.views = doc.snapshot.view.pages.map((page, index) => new PageView(this.container, page, index));
    this.keys.set(-1, pagesKey(doc));
    for (const view of this.views) this.observer?.observe(view.slot);
  }

  /** Keeps the place of the reader when the order, rotation or size of pages changes. */
  private rebuild(doc: DocState): void {
    const anchorId = doc.snapshot.view.pages[doc.page]?.id;
    const old = this.views.find((view) => view.info.id === anchorId) ?? this.views[Math.min(doc.page, this.views.length - 1)];
    const offset = old ? this.container.scrollTop - old.slot.offsetTop : 0;
    const scrollTop = this.container.scrollTop;
    for (const view of this.views) {
      this.observer?.unobserve(view.slot);
      view.release();
      view.slot.remove();
    }
    this.build(doc);
    const fresh = this.views.find((view) => view.info.id === anchorId) ?? this.views[Math.min(doc.page, this.views.length - 1)];
    this.container.scrollTop = fresh ? fresh.slot.offsetTop + offset : scrollTop;
  }

  computeZoom(doc: DocState): number {
    const width = Math.max(60, this.container.clientWidth - 2*padding());
    const height = Math.max(60, this.container.clientHeight - 2*padding());
    const page = doc.snapshot.view.pages[doc.page] ?? doc.snapshot.view.pages[0];
    if (!page) return 1;
    const size = viewSize(page);
    if (doc.zoomMode === "width") return clamp(width / size.x, MIN_ZOOM, MAX_ZOOM);
    if (doc.zoomMode === "manual") return clamp(doc.zoom || 1, MIN_ZOOM, MAX_ZOOM);
    return clamp(Math.min(width / size.x, height / size.y), MIN_ZOOM, MAX_ZOOM);
  }

  /** Zoom for a zoom mode around a point (pixels per page unit). */
  zoomFor(doc: DocState, mode: "fit" | "width", index = doc.page): number {
    const width = Math.max(60, this.container.clientWidth - 2*padding());
    const height = Math.max(60, this.container.clientHeight - 2*padding());
    const page = doc.snapshot.view.pages[index];
    if (!page) return this.zoom;
    const size = viewSize(page);
    return clamp(mode === "width" ? width / size.x : Math.min(width / size.x, height / size.y), MIN_ZOOM, MAX_ZOOM);
  }

  // ----- rendering -----------------------------------------------------------------------

  /** Schedules a frame; `relayout` recomputes sizes first. */
  request(relayout = false, zoom = this.zoom): void {
    if (relayout) this.zoom = zoom;
    if (this.frame) return;
    this.frame = requestAnimationFrame(() => {
      this.frame = 0;
      this.render();
    });
  }

  private render(): void {
    const doc = this.doc;
    if (!doc || doc.id !== this.docId) return;
    const runtime = runtimeOf(doc.id);
    const renders = new Map(doc.snapshot.render.map((render) => [render.id, render]));
    let resized = false;
    for (const view of this.views) {
      if (view.layout(this.zoom)) resized = true;
    }
    const first = this.views[0], last = this.views.at(-1);
    if (first && last) {
      const room = this.container.clientHeight;
      first.slot.style.marginTop = Math.max(0, (room-first.height)/2-padding())+"px";
      last.slot.style.marginBottom = Math.max(0, (room-last.height)/2-padding())+"px";
    }
    if (resized) this.version++;
    if (Math.abs(this.zoom - this.lastZoom) > 0.0005) {
      this.lastZoom = this.zoom;
      this.onZoom?.();
    }
    this.container.dataset.tool = doc.tool;
    const zoom = this.zoom;
    const selected = this.selectedFrame(doc);
    for (const view of this.views) {
      if (!view.live) continue;
      const pageId = view.info.id;
      const source = specForPage(doc, runtime, renders.get(pageId), view.info.rotation);
      if (source.spec && !source.bytes && renders.get(pageId)?.doc) {
        const index = renders.get(pageId)!.doc - 1;
        if (!this.loadSources.has(index)) {
          this.loadSources.add(index);
          runtime.client
            .sourceBytes(index)
            .then((bytes: Uint8Array) => {
              runtime.sources.set(index, bytes);
              this.request();
            })
            .finally(() => this.loadSources.delete(index));
        }
      }
      void view.renderBase(source.spec, source.bytes, this.docs);
      const ui: PageUi = {
        objects: objectsOf(doc, pageId),
        layouts: doc.layouts[String(pageId)] ?? {},
        images: runtime.images,
        hidden: this.hidden,
        marks: this.marks.get(pageId) ?? [],
        mode: doc.mode,
        tool: doc.tool,
        selected: selected && selected.pageId === pageId ? selected : null,
        handles: selected && selected.pageId === pageId ? this.handleKind(doc, selected.objectId) : "none",
        hovered: this.hovered && this.hovered.pageId === pageId ? this.frameOf(doc, pageId, this.hovered.objectId) : null,
      };
      if (this.preview && this.preview.pageId === pageId) {
        ui.overrides = this.preview.overrides;
        ui.extra = this.preview.extra;
        ui.ghost = this.preview.ghost ?? null;
        ui.rubber = this.preview.rubber ?? null;
      }
      const key = `${this.version}|${ui.objects.length}|${ui.marks.length}|${ui.selected?.objectId ?? 0}|${ui.hovered?.objectId ?? 0}|${ui.overrides?.size ?? 0}|${ui.extra?.length ?? 0}|${ui.ghost ? 1 : 0}|${ui.rubber ? 1 : 0}|${ui.hidden.size}|${ui.mode}|${ui.tool}`;
      view.renderOverlay(ui, key);
      view.renderFrames(ui);
      renderControls(view, doc, ui, `${doc.snapshot.view.revision}|${ui.mode}|${ui.tool}|${doc.snapshot.view.fields.filter(([id]) => id === pageId).length}|${this.preview ? 1 : 0}|${view.zoom}|${source.spec?.key ?? ""}|${source.spec?.index ?? ""}|${source.bytes ? 1 : 0}`, this.docs, source.spec, source.bytes);
    }
  }

  selectedFrame(doc: DocState): ({ pageId: number } & FrameInfo) | null {
    const selection = doc.selection;
    if (!selection || selection.kind !== "object") return null;
    const frame = this.frameOf(doc, selection.pageId, selection.objectId);
    return frame ? { pageId: selection.pageId, ...frame } : null;
  }

  frameOf(doc: DocState, pageId: number, objectId: number): FrameInfo | null {
    const object = (this.preview?.pageId === pageId ? this.preview.overrides?.get(objectId) : undefined) ?? objectsOf(doc, pageId).find((item) => item.id === objectId);
    const view = this.views.find((item) => item.info.id === pageId);
    return object && view ? { frame: frameOfPage(view.info, object), objectId } : null;
  }

  handleKind(doc: DocState, objectId: number): "corners" | "sides" | "none" {
    const selected = doc.selection;
    if (!selected || selected.kind !== "object") return "none";
    const object = objectsOf(doc, selected.pageId).find((item) => item.id === objectId);
    return object?.kind === "signature" || object?.kind === "image" ? "sides" : "corners";
  }

  /** Forces the overlays to be drawn again after something outside the state changed. */
  invalidate(): void {
    this.version++;
  }

  /** Marks of a page set by a tool (search, redaction, OCR review). */
  setMarks(pageId: number, marks: Mark[]): void {
    this.marks.set(pageId, marks);
    this.version++;
    this.request();
  }

  setPreview(preview: Viewer["preview"]): void {
    this.preview = preview;
    this.version++;
    this.request();
  }

  setHovered(hovered: Viewer["hovered"]): void {
    if ((hovered?.objectId ?? 0) === (this.hovered?.objectId ?? 0) && (hovered?.pageId ?? 0) === (this.hovered?.pageId ?? 0)) return;
    this.hovered = hovered;
    this.version++;
    this.request();
  }

  setHidden(kinds: Iterable<string>): void {
    this.hidden = new Set(kinds);
    this.version++;
    this.request();
  }

  // ----- scrolling -----------------------------------------------------------------------

  private onScroll = (): void => {
    if (this.scrollFrame) return;
    this.scrollFrame = requestAnimationFrame(() => {
      this.scrollFrame = 0;
      const doc = this.doc;
      if (!doc) return;
      const index = this.pageAtCenter();
      if (index >= 0 && (index !== doc.page || doc.scroll !== this.container.scrollTop)) updateDoc(doc.id, (item) => ({ ...item, page: index, scroll: this.container.scrollTop }));
    });
  };

  pageAtCenter(): number {
    const center = this.container.scrollTop + this.container.clientHeight / 2;
    let index = -1;
    for (const view of this.views) {
      if (view.slot.offsetTop <= center) index = view.index;
      else break;
    }
    return index;
  }

  scrollTo(index: number, smooth = false): void {
    const doc = this.doc;
    const view = this.views[index];
    if (!doc || !view) return;
    if (doc.zoomMode === "fit" || doc.zoomMode === "width") {
      const zoom = this.zoomFor(doc, doc.zoomMode, index);
      if (Math.abs(zoom - this.zoom) > 0.001) {
        this.zoom = zoom;
        this.request(true, zoom);
      }
    }
    this.container.scrollTo({ top: view.slot.offsetTop - Math.max(padding(),(this.container.clientHeight-view.height)/2), behavior: smooth ? "smooth" : "auto" });
    if (doc.page !== index) updateDoc(doc.id, (item) => ({ ...item, page: index }));
  }

  /** Brings a rectangle of a page (in page units) into view. */
  revealPageRect(index: number, rect: Rect): void {
    const doc = this.doc;
    const view = this.views[index];
    if (!doc || !view) return;
    const size = viewSize(view.info);
    const turned = view.info.rotation % 180 !== 0;
    const pageW = turned ? size.y : size.x;
    const pageH = turned ? size.x : size.y;
    const relative = (rect.y / pageH) * view.height;
    const top = view.slot.offsetTop + relative - this.container.clientHeight / 2 + (rect.h / pageH) * view.height;
    this.container.scrollTo({ top: Math.max(0, top) });
  }

  // ----- images of pages ----------------------------------------------------------------

  /** Renders pages as bitmaps at `zoom`, page content with the objects of the model. */
  /** The page content alone (no objects of the model): what OCR and scans read. */
  async pageBitmap(doc: DocState, index: number, zoom: number): Promise<HTMLCanvasElement | null> {
    const view = this.views[index];
    if (!view) return null;
    const runtime = runtimeOf(doc.id);
    const render = doc.snapshot.render.find((item) => item.id === view.info.id);
    const source = specForPage(doc, runtime, render, view.info.rotation);
    const size = viewSize(view.info);
    if (!source.spec || !source.bytes) return null;
    await this.docs.load(source.spec.key, source.bytes);
    const canvas = document.createElement("canvas");
    const css = { w: size.x * zoom, h: size.y * zoom };
    canvas.width = Math.max(1, Math.round(css.w));
    canvas.height = Math.max(1, Math.round(css.h));
    const ok = await paintPage(this.docs, source.spec, zoom, 1, canvas, css, { cancelled: false }).catch(() => false);
    return ok ? canvas : null;
  }

  /** A page with its objects, for image export and printing. */
  async pageImage(doc: DocState, index: number, zoom: number): Promise<HTMLCanvasElement | null> {
    const canvas = await this.pageBitmap(doc, index, zoom);
    if (!canvas) return null;
    const view = this.views[index];
    const runtime = runtimeOf(doc.id);
    const overlay = document.createElement("canvas");
    drawOverlay(overlay, {
      page: view.info,
      zoom,
      dpr: 1,
      objects: objectsOf(doc, view.info.id),
      layouts: doc.layouts[String(view.info.id)] ?? {},
      images: runtime.images,
      hidden: new Set(["link", "note"]),
      marks: [],
    });
    canvas.getContext("2d")!.drawImage(overlay, 0, 0);
    return canvas;
  }

  /** Thumbnail canvas of a page for the pages panel, with the objects of the model. */
  async thumbnail(doc: DocState, index: number, width: number): Promise<HTMLCanvasElement | null> {
    const view = this.views[index];
    if (!view) return null;
    const runtime = runtimeOf(doc.id);
    const render = doc.snapshot.render.find((item) => item.id === view.info.id);
    const source = specForPage(doc, runtime, render, view.info.rotation);
    if (!source.spec || !source.bytes) return null;
    await this.docs.load(source.spec.key, source.bytes);
    const size = viewSize(view.info);
    const height = (width * size.y) / size.x;
    const canvas = document.createElement("canvas");
    const dpr = 2;
    canvas.width = Math.max(1, Math.round(width * dpr));
    canvas.height = Math.max(1, Math.round(height * dpr));
    const cancel = { cancelled: false };
    const ok = await drawThumbnail(this.docs, source.spec, width, height, canvas.getContext("2d")!, cancel).catch(() => false);
    if (!ok) return null;
    const overlay = document.createElement("canvas");
    drawOverlay(overlay, {
      page: view.info,
      zoom: width / size.x,
      dpr,
      objects: objectsOf(doc, view.info.id),
      layouts: doc.layouts[String(view.info.id)] ?? {},
      images: runtime.images,
      hidden: new Set(["link", "note"]),
      marks: [],
    });
    canvas.getContext("2d")!.drawImage(overlay, 0, 0);
    return canvas;
  }
}

export { paintPage, GAP };
