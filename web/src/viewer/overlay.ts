// Draws the objects of the model onto a canvas over the page. Every shape is drawn
// the way the writer in Rust draws it in the PDF (same layout, same padding, same
// stroke smoothing), so what the user sees is what the exported file contains.
import { fontMetrics } from "../engine/metrics";
import type { Overlay, PageInfo, Rect, TextLayout } from "../engine/types";
import type { ImageEntry } from "../state/store";
import { frameOf, inkBounds, pageToView, rectToView, strokeAll, type Frame } from "./geometry";

const FAMILIES: Record<string, [string, number]> = {
  manrope: ["Manrope", 400],
  manropeBold: ["Manrope", 700],
  prata: ["Prata", 400],
};

export const INK = "#142947";

/** Marks in page space drawn under or over the objects. */
export interface Mark {
  rect: Rect;
  kind: "hit" | "now" | "select" | "redact" | "suggest" | "image";
}

export interface DrawInput {
  page: PageInfo;
  /** Pixels per page unit. */
  zoom: number;
  /** Device pixels per CSS pixel. */
  dpr: number;
  objects: Overlay[];
  layouts: Record<string, TextLayout>;
  images: Map<number, ImageEntry>;
  /** Kinds the interface hides at the moment. */
  hidden: Set<string>;
  /** Objects shown instead of the ones with the same id (while dragging). */
  overrides?: Map<number, Overlay>;
  /** Additional objects drawn on top. */
  extra?: Overlay[];
  marks?: Mark[];
  /** Object ids that must not be drawn (being edited elsewhere). */
  skip?: Set<number>;
}

/** Device pixel ratio capped so that a page canvas stays within browser limits. */
export function effectiveDpr(widthPx: number, heightPx: number, wanted = window.devicePixelRatio || 1): number {
  const limit = 32_000_000;
  const ratio = Math.min(wanted, 3);
  const area = widthPx * heightPx * ratio * ratio;
  return area > limit ? Math.max(0.5, Math.sqrt(limit / (widthPx * heightPx))) : ratio;
}

function rgb(hex: string): string {
  return /^#[0-9a-f]{6}$/i.test(hex) ? hex : "#000000";
}

function setFont(ctx: CanvasRenderingContext2D, face: string, size: number): void {
  const [family, weight] = FAMILIES[face] ?? FAMILIES.manrope;
  ctx.font = `${weight} ${size}px "${family}"`;
}

/** Text of a text object in a frame whose origin is the top-left of its box. */
function drawText(ctx: CanvasRenderingContext2D, object: Overlay, layout: TextLayout | undefined): void {
  if (!layout) return;
  const size = object.size ?? 12;
  const tracking = object.tracking ?? 0;
  const align = object.align ?? "left";
  const thickness = Math.max(1, size / 16);
  ctx.fillStyle = rgb(object.color ?? INK);
  ctx.textBaseline = "alphabetic";
  ctx.textAlign = "left";
  (ctx as CanvasRenderingContext2D & { fontKerning?: string }).fontKerning = "none";
  for (const [index, line] of layout.lines.entries()) {
    const x0 = align === "center" ? (object.w - line.width) / 2 : align === "right" ? object.w - line.width : 0;
    const baseline = layout.firstBaseline + index * layout.lineHeight;
    const chars = Array.from(line.text);
    let x = x0;
    for (const [position, glyph] of line.glyphs.entries()) {
      ctx.save();
      setFont(ctx, glyph.face, size);
      ctx.translate(x, baseline);
      if (object.italic) ctx.transform(1, 0, -0.2, 1, 0, 0);
      if (glyph.id === 0) {
        ctx.strokeStyle = rgb(object.color ?? INK);
        ctx.lineWidth = Math.max(0.5, size / 24);
        ctx.strokeRect(0.04 * size, -0.72 * size, 0.52 * size, 0.74 * size);
      } else {
        ctx.fillText(chars[position] ?? "", 0, 0);
      }
      ctx.restore();
      x += glyph.advance * size + tracking;
    }
    if (object.underline) ctx.fillRect(x0, baseline + size * 0.18, line.width, thickness);
    if (object.strike) ctx.fillRect(x0, baseline - size * 0.3 - thickness, line.width, thickness);
  }
}

/** A typed name in its frame: the height fixes the size, the width stretches it, the slant leans it. */
function drawTypedSignature(ctx: CanvasRenderingContext2D, object: Overlay, layout: TextLayout | undefined): void {
  const name = (object.name ?? "").trim();
  if (!name || !layout) return;
  const metrics = fontMetrics["Prata-Regular"];
  const size = object.h / (metrics.ascent - metrics.descent);
  // The engine lays the name out at size 1; the stretch is the one the file is written with.
  const stretch = Math.min(50, Math.max(0.05, (object.w * 0.92) / Math.max(0.1, layout.width * size)));
  ctx.fillStyle = rgb(object.color ?? INK);
  ctx.textBaseline = "alphabetic";
  ctx.textAlign = "left";
  ctx.save();
  ctx.translate(0, metrics.ascent * size);
  ctx.transform(stretch, 0, -0.2, 1, 0, 0);
  const line = layout.lines[0];
  const chars = Array.from(line?.text ?? name);
  let x = 0;
  for (const [position, glyph] of (line?.glyphs ?? []).entries()) {
    setFont(ctx, glyph.face, size);
    ctx.fillText(chars[position] ?? "", x, 0);
    x += glyph.advance * size;
  }
  ctx.restore();
}

function drawShape(ctx: CanvasRenderingContext2D, object: Overlay): void {
  const circle = object.kind === "circle";
  const fill = !!object.fill && object.fill !== "none";
  const stroke = !!object.stroke && object.stroke !== "none" && (object.strokeWidth ?? 0) > 0;
  ctx.beginPath();
  if (circle) ctx.ellipse(object.w / 2, object.h / 2, object.w / 2, object.h / 2, 0, 0, Math.PI * 2);
  else ctx.rect(0, 0, object.w, object.h);
  if (fill) {
    ctx.fillStyle = rgb(object.fill!);
    ctx.fill();
  }
  if (stroke) {
    ctx.lineWidth = object.strokeWidth!;
    ctx.strokeStyle = rgb(object.stroke!);
    ctx.stroke();
  }
}

/** Draws one object in a frame whose origin is the centre of its box (rotated). */
function drawObjectLocal(ctx: CanvasRenderingContext2D, object: Overlay, input: DrawInput): void {
  ctx.globalAlpha = Math.max(0, Math.min(100, object.opacity ?? 100)) / 100;
  ctx.translate(-object.w / 2, -object.h / 2);
  switch (object.kind) {
    case "text":
      drawText(ctx, object, input.layouts[String(object.id)]);
      break;
    case "signature":
      if (typeof object.name === "string") drawTypedSignature(ctx, object, input.layouts[String(object.id)]);
      else {
        const lines = object.lines ?? [];
        const bounds = inkBounds(lines, object.width ?? 3);
        ctx.save();
        ctx.scale(object.w / bounds.w, object.h / bounds.h);
        ctx.translate(-bounds.x, -bounds.y);
        strokeAll(ctx, lines, object.width ?? 3, rgb(object.color ?? INK));
        ctx.restore();
      }
      break;
    case "image": {
      const entry = input.images.get(object.src ?? -1);
      if (entry?.bitmap) ctx.drawImage(entry.bitmap, 0, 0, object.w, object.h);
      break;
    }
    case "square":
    case "circle":
      drawShape(ctx, object);
      break;
    case "highlight": {
      ctx.save();
      ctx.globalCompositeOperation = "multiply";
      ctx.fillStyle = rgb(object.color ?? "#ffce17");
      ctx.fillRect(0, 0, object.w, object.h);
      ctx.restore();
      break;
    }
    case "underline":
    case "strikeOut": {
      const thin = Math.min(3, Math.max(1, object.h));
      const top = object.kind === "underline" ? object.h - thin : object.h / 2 - thin / 2;
      ctx.fillStyle = rgb(object.color ?? "#ffce17");
      ctx.fillRect(0, top, object.w, thin);
      break;
    }
    case "ink":
      strokeAll(ctx, object.lines ?? [], object.width ?? 2, rgb(object.color ?? INK));
      break;
    default:
      break;
  }
}

function drawObject(ctx: CanvasRenderingContext2D, object: Overlay, input: DrawInput): void {
  if (input.hidden.has(object.kind) || input.skip?.has(object.id)) return;
  const frame = frameOf(input.page, object);
  ctx.save();
  ctx.translate(frame.cx, frame.cy);
  ctx.rotate((frame.angle * Math.PI) / 180);
  drawObjectLocal(ctx, object, input);
  ctx.restore();
}

function markRect(ctx: CanvasRenderingContext2D, page: PageInfo, rect: Rect): void {
  const view = rectToView(page, rect);
  ctx.fillRect(view.x, view.y, view.w, view.h);
  ctx.strokeRect(view.x, view.y, view.w, view.h);
}

const MARK_STYLE: Record<Mark["kind"], [string, string]> = {
  hit: ["#ffce1766", "transparent"],
  now: ["#ff9f1a99", "#dc8319"],
  select: ["#6741df40", "#6741df"],
  redact: ["#1b1b22", "#000000"],
  suggest: ["#5a1f6f70", "#3c1268"],
  image: ["transparent", "#7445fd"],
};

/** Fills the whole overlay canvas: marks under the objects, then the objects in order. */
export function drawOverlay(canvas: HTMLCanvasElement, input: DrawInput): void {
  const { ctx, width, height } = context(canvas, input);
  ctx.clearRect(0, 0, width, height);
  ctx.setTransform(input.zoom * input.dpr, 0, 0, input.zoom * input.dpr, 0, 0);
  for (const mark of input.marks ?? []) {
    const [fill, stroke] = MARK_STYLE[mark.kind];
    ctx.fillStyle = fill;
    ctx.strokeStyle = stroke;
    ctx.lineWidth = stroke === "transparent" ? 0 : 1.5 / input.zoom;
    markRect(ctx, input.page, mark.rect);
  }
  const overrides = input.overrides;
  for (const object of input.objects) {
    const override = overrides?.get(object.id);
    drawObject(ctx, override ?? object, input);
  }
  for (const object of input.extra ?? []) drawObject(ctx, object, input);
  ctx.setTransform(1, 0, 0, 1, 0, 0);
}

export interface Context {
  ctx: CanvasRenderingContext2D;
  width: number;
  height: number;
}

export function context(canvas: HTMLCanvasElement, input: Pick<DrawInput, "zoom" | "dpr" | "page">): Context {
  const size = viewSizeOf(input.page);
  const width = Math.max(1, Math.round(size.x * input.zoom * input.dpr));
  const height = Math.max(1, Math.round(size.y * input.zoom * input.dpr));
  if (canvas.width !== width || canvas.height !== height) {
    canvas.width = width;
    canvas.height = height;
  }
  return { ctx: canvas.getContext("2d")!, width, height };
}

function viewSizeOf(page: PageInfo): { x: number; y: number } {
  return page.rotation % 180 === 0 ? { x: page.width, y: page.height } : { x: page.height, y: page.width };
}

export { frameOf, pageToView, type Frame };
