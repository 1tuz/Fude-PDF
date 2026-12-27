// One page of the viewer: its slot in the scroll container (always present, keeps the
// layout), and — while it is near the viewport — the canvases and controls on it.
import type { Field, Overlay, PageInfo, Rect, RenderInfo, TextLayout } from "../engine/types";
import type { DocState, ImageEntry } from "../state/store";
import { el } from "../ui/dom";
import { frameOf, rectToView, type Frame } from "./geometry";
import { drawOverlay, effectiveDpr, type Mark } from "./overlay";
import { paintPage, type PdfDocs, type PdfSpec } from "./pdfdocs";

export interface FrameInfo {
  frame: Frame;
  objectId: number;
}

/** What the interface draws over the page content of one page. */
export interface PageUi {
  objects: Overlay[];
  layouts: Record<string, TextLayout>;
  images: Map<number, ImageEntry>;
  hidden: Set<string>;
  marks: Mark[];
  overrides?: Map<number, Overlay>;
  extra?: Overlay[];
  /** Objects being edited elsewhere and not drawn here. */
  skip?: Set<number>;
  selected?: FrameInfo | null;
  /** `sides` adds the side handles of signatures and images. */
  handles: "corners" | "sides" | "none";
  hovered?: FrameInfo | null;
  ghost?: Frame | null;
  rubber?: Rect | null;
  fields?: Field[];
  mode: string;
  tool: string;
}

export function place(node: HTMLElement, frame: Frame, zoom: number): void {
  node.style.left = `${(frame.cx - frame.w / 2) * zoom}px`;
  node.style.top = `${(frame.cy - frame.h / 2) * zoom}px`;
  node.style.width = `${frame.w * zoom}px`;
  node.style.height = `${frame.h * zoom}px`;
  node.style.transform = frame.angle ? `rotate(${frame.angle}deg)` : "";
}

export function placeRect(node: HTMLElement, rect: Rect, zoom: number): void {
  node.style.left = `${rect.x * zoom}px`;
  node.style.top = `${rect.y * zoom}px`;
  node.style.width = `${rect.w * zoom}px`;
  node.style.height = `${rect.h * zoom}px`;
  node.style.transform = "";
}

export class PageView {
  readonly slot: HTMLDivElement;
  pageEl: HTMLDivElement | null = null;
  private base: HTMLCanvasElement | null = null;
  private overlay: HTMLCanvasElement | null = null;
  private ui: HTMLDivElement | null = null;
  private frame: HTMLDivElement | null = null;
  private selection: HTMLDivElement | null = null;
  private ghost: HTMLDivElement | null = null;
  private rubber: HTMLDivElement | null = null;
  controls: HTMLDivElement | null = null;
  spec: PdfSpec | null = null;
  zoom = 0;
  width = 0;
  height = 0;
  private painted = "";
  private cancel = { cancelled: false };
  controlsKey = "";
  private uiKey = "";

  constructor(container: HTMLElement, readonly info: PageInfo, readonly index: number) {
    this.slot = el("div", { class: "slot", "data-page": String(index) });
    container.append(this.slot);
  }

  get live(): boolean {
    return this.pageEl !== null;
  }

  /** Sizes the slot (and the page when it exists) for a zoom. Returns whether it changed. */
  layout(zoom: number): boolean {
    const turned = this.info.rotation % 180 !== 0;
    const width = (turned ? this.info.height : this.info.width) * zoom;
    const height = (turned ? this.info.width : this.info.height) * zoom;
    const changed = zoom !== this.zoom;
    this.zoom = zoom;
    this.width = width;
    this.height = height;
    this.slot.style.width = `${width}px`;
    this.slot.style.height = `${height}px`;
    if (this.pageEl) {
      this.pageEl.style.width = `${width}px`;
      this.pageEl.style.height = `${height}px`;
    }
    return changed;
  }

  /** Creates the page with its canvases. */
  ensure(): void {
    if (this.pageEl) return;
    this.pageEl = el("div", { class: "page", "data-page": String(this.index) });
    this.base = el("canvas", { class: "base", "aria-hidden": "true" });
    this.overlay = el("canvas", { class: "overlay", "aria-hidden": "true" });
    this.ui = el("div", { class: "ui" });
    this.frame = el("div", { class: "frame", "aria-hidden": "true" });
    this.selection = el("div", { class: "selFrame", "aria-hidden": "true" });
    this.ghost = el("div", { class: "ghost", "aria-hidden": "true" });
    this.rubber = el("div", { class: "rubber", "aria-hidden": "true" });
    this.controls = el("div", { class: "controls" });
    this.ui.append(this.controls, this.frame, this.ghost, this.rubber, this.selection);
    this.pageEl.append(this.base, this.overlay, this.ui);
    this.pageEl.style.width = `${this.width}px`;
    this.pageEl.style.height = `${this.height}px`;
    this.slot.append(this.pageEl);
  }

  /** Frees the canvases of a page far from the viewport. */
  release(): void {
    this.cancel.cancelled = true;
    this.painted = "";
    this.controlsKey = "";
    this.uiKey = "";
    this.pageEl?.remove();
    this.pageEl = null;
    this.base = this.overlay = null;
    this.ui = this.frame = this.ghost = this.rubber = null;
    this.controls = null;
    this.selection = null;
  }

  /** A point of the client area in view units. */
  point(clientX: number, clientY: number): { x: number; y: number } {
    const bounds = this.slot.getBoundingClientRect();
    return { x: (clientX - bounds.left) / this.zoom, y: (clientY - bounds.top) / this.zoom };
  }

  /** Paints the page content when it is not yet shown at this version and zoom. */
  async renderBase(spec: PdfSpec | null, bytes: Uint8Array | null, docs: PdfDocs): Promise<void> {
    if (!this.pageEl || !this.base) return;
    const key = spec && bytes ? `${spec.key}|${spec.index}|${this.zoom}|${spec.rotation}|${spec.crop.join()}` : "";
    if (key === this.painted) return;
    this.cancel.cancelled = true;
    const cancel = { cancelled: false };
    this.cancel = cancel;
    if (!spec || !bytes) {
      this.pageEl.classList.add("blank");
      this.painted = key;
      return;
    }
    this.painted = key;
    const canvas = document.createElement("canvas");
    const dpr = effectiveDpr(this.width, this.height);
    canvas.width = Math.max(1, Math.round(this.width * dpr));
    canvas.height = Math.max(1, Math.round(this.height * dpr));
    this.pageEl.classList.remove("blank");
    try {
      await docs.load(spec.key, bytes);
      const ok = await paintPage(docs, spec, this.zoom, dpr, canvas, { w: this.width, h: this.height }, cancel);
      if (ok && !cancel.cancelled && this.base) {
        this.base.replaceWith(canvas);
        canvas.className = "base";
        canvas.setAttribute("aria-hidden", "true");
        this.base = canvas;
      }
    } catch (error) {
      if (!cancel.cancelled) this.painted = "";
      if (!cancel.cancelled) console.warn("[fude] page", this.index + 1, error);
    }
  }

  /** Draws the objects of the model and the interface marks. */
  renderOverlay(ui: PageUi, key: string): void {
    if (!this.pageEl || !this.overlay) return;
    const page = this.pageEl;
    const dpr = effectiveDpr(this.width, this.height);
    if (key === this.uiKey) return;
    this.uiKey = key;
    page.classList.toggle("dim", ui.hidden.size > 0 && ui.hidden.has("highlight"));
    drawOverlay(this.overlay, {
      page: this.info,
      zoom: this.zoom,
      dpr,
      objects: ui.objects,
      layouts: ui.layouts,
      images: ui.images,
      hidden: ui.hidden,
      marks: ui.marks,
      overrides: ui.overrides,
      extra: ui.extra,
      skip: ui.skip,
    });
  }

  /** Selection frame, handles, hover outline, ghost and rubber band. */
  renderFrames(ui: PageUi): void {
    if (!this.pageEl || !this.frame || !this.selection || !this.ghost || !this.rubber) return;
    const zoom = this.zoom;
    const hovered = ui.hovered && (!ui.selected || ui.hovered.objectId !== ui.selected.objectId) ? ui.hovered : null;
    this.frame.classList.toggle("on", !!hovered);
    if (hovered) place(this.frame, hovered.frame, zoom);
    this.selection.classList.toggle("on", !!ui.selected);
    if (ui.selected) {
      place(this.selection, ui.selected.frame, zoom);
      const points: string[] = [];
      if (ui.handles !== "none") points.push("-1,-1", "1,-1", "-1,1", "1,1");
      if (ui.handles === "sides" && ui.selected.frame.w * zoom > 48) points.push("0,-1", "0,1");
      if (ui.handles === "sides" && ui.selected.frame.h * zoom > 36) points.push("-1,0", "1,0");
      const signature = points.join(";");
      if (this.selection.dataset.points !== signature) {
        this.selection.dataset.points = signature;
        this.selection.innerHTML = `<div class="pad"></div>${points
          .map((point) => {
            const [u, v] = point.split(",").map(Number);
            const cursor = u === 0 ? "ns" : v === 0 ? "ew" : u === v ? "nwse" : "nesw";
            const side = u === 0 || v === 0;
            return `<b data-corner="${u},${v}" style="cursor:${cursor}-resize;left:${((u + 1) / 2) * 100}%;top:${((v + 1) / 2) * 100}%;${side ? `width:${u === 0 ? 16 : 8}px;height:${v === 0 ? 16 : 8}px` : ""}"></b>`;
          })
          .join("")}`;
      }
    }
    this.ghost.classList.toggle("on", !!ui.ghost);
    if (ui.ghost) place(this.ghost, ui.ghost, zoom);
    this.rubber.classList.toggle("on", !!ui.rubber);
    if (ui.rubber) placeRect(this.rubber, ui.rubber, zoom);
  }
}

export { frameOf, rectToView };
