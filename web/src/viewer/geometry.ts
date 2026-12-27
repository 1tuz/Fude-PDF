// Page space (model: units of the page, origin top-left of the CropBox, y down) and
// view space (the page as displayed, after its rotation) — the same conversions the
// Rust model uses, so the editor and the exported file agree on every position.
import type { Overlay, PageInfo, Rect } from "../engine/types";

export interface Vec {
  x: number;
  y: number;
}

/** Size of the page as displayed, in page units. */
export function viewSize(page: Pick<PageInfo, "width" | "height" | "rotation">): Vec {
  return page.rotation % 180 === 0 ? { x: page.width, y: page.height } : { x: page.height, y: page.width };
}

export function pageToView(page: Pick<PageInfo, "width" | "height" | "rotation">, x: number, y: number): Vec {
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

export function viewToPage(page: Pick<PageInfo, "width" | "height" | "rotation">, x: number, y: number): Vec {
  switch (((page.rotation % 360) + 360) % 360) {
    case 90:
      return { x: y, y: page.height - x };
    case 180:
      return { x: page.width - x, y: page.height - y };
    case 270:
      return { x: page.width - y, y: x };
    default:
      return { x, y };
  }
}

/** A vector (a difference of two points) from view space to page space. */
export function deltaViewToPage(page: Pick<PageInfo, "rotation">, dx: number, dy: number): Vec {
  switch (((page.rotation % 360) + 360) % 360) {
    case 90:
      return { x: dy, y: -dx };
    case 180:
      return { x: -dx, y: -dy };
    case 270:
      return { x: -dy, y: dx };
    default:
      return { x: dx, y: dy };
  }
}

/** A vector from page space to view space. */
export function deltaPageToView(page: Pick<PageInfo, "rotation">, dx: number, dy: number): Vec {
  switch (((page.rotation % 360) + 360) % 360) {
    case 90:
      return { x: -dy, y: dx };
    case 180:
      return { x: -dx, y: -dy };
    case 270:
      return { x: dy, y: -dx };
    default:
      return { x: dx, y: dy };
  }
}

/** Angle (clockwise degrees on screen) at which an object with `angle` in page space appears. */
export function viewAngle(page: Pick<PageInfo, "rotation">, angle: number): number {
  return (((angle + page.rotation) % 360) + 360) % 360;
}

/** The object as displayed: centre in view units, size and clockwise angle. */
export interface Frame {
  cx: number;
  cy: number;
  w: number;
  h: number;
  angle: number;
}

export function frameOf(page: Pick<PageInfo, "width" | "height" | "rotation">, object: Pick<Overlay, "x" | "y" | "w" | "h" | "angle">): Frame {
  const centre = pageToView(page, object.x + object.w / 2, object.y + object.h / 2);
  return { cx: centre.x, cy: centre.y, w: object.w, h: object.h, angle: viewAngle(page, object.angle ?? 0) };
}

/** A view-space point in the local frame of the object: `x` in `[-w/2, w/2]`, `y` in `[-h/2, h/2]`. */
export function toLocal(frame: Frame, vx: number, vy: number): Vec {
  const radians = (-frame.angle * Math.PI) / 180;
  const dx = vx - frame.cx;
  const dy = vy - frame.cy;
  return { x: dx * Math.cos(radians) - dy * Math.sin(radians), y: dx * Math.sin(radians) + dy * Math.cos(radians) };
}

export function insideFrame(frame: Frame, vx: number, vy: number, slack = 0): boolean {
  const local = toLocal(frame, vx, vy);
  return Math.abs(local.x) <= frame.w / 2 + slack && Math.abs(local.y) <= frame.h / 2 + slack;
}

/** Axis-aligned bounds of the rotated frame in view units. */
export function frameBounds(frame: Frame): Rect {
  const radians = (frame.angle * Math.PI) / 180;
  const cos = Math.abs(Math.cos(radians));
  const sin = Math.abs(Math.sin(radians));
  const w = frame.w * cos + frame.h * sin;
  const h = frame.w * sin + frame.h * cos;
  return { x: frame.cx - w / 2, y: frame.cy - h / 2, w, h };
}

/** Axis-aligned rectangle in page space → axis-aligned bounds in view units. */
export function rectToView(page: Pick<PageInfo, "width" | "height" | "rotation">, rect: Rect): Rect {
  const corners = [
    pageToView(page, rect.x, rect.y),
    pageToView(page, rect.x + rect.w, rect.y),
    pageToView(page, rect.x, rect.y + rect.h),
    pageToView(page, rect.x + rect.w, rect.y + rect.h),
  ];
  const xs = corners.map((corner) => corner.x);
  const ys = corners.map((corner) => corner.y);
  const x = Math.min(...xs);
  const y = Math.min(...ys);
  return { x, y, w: Math.max(...xs) - x, h: Math.max(...ys) - y };
}

/** Axis-aligned rectangle in view units → axis-aligned bounds in page space. */
export function rectToPage(page: Pick<PageInfo, "width" | "height" | "rotation">, rect: Rect): Rect {
  const corners = [
    viewToPage(page, rect.x, rect.y),
    viewToPage(page, rect.x + rect.w, rect.y),
    viewToPage(page, rect.x, rect.y + rect.h),
    viewToPage(page, rect.x + rect.w, rect.y + rect.h),
  ];
  const xs = corners.map((corner) => corner.x);
  const ys = corners.map((corner) => corner.y);
  const x = Math.min(...xs);
  const y = Math.min(...ys);
  return { x, y, w: Math.max(...xs) - x, h: Math.max(...ys) - y };
}

export function rectsIntersect(a: Rect, b: Rect): boolean {
  return a.x < b.x + b.w && b.x < a.x + a.w && a.y < b.y + b.h && b.y < a.y + a.h;
}

export function unionRects(rects: Rect[]): Rect {
  const x = Math.min(...rects.map((rect) => rect.x));
  const y = Math.min(...rects.map((rect) => rect.y));
  return { x, y, w: Math.max(...rects.map((rect) => rect.x + rect.w)) - x, h: Math.max(...rects.map((rect) => rect.y + rect.h)) - y };
}

/** Rectangle a pointer dragged out in view units, normalised. */
export function rubberRect(start: Vec, end: Vec): Rect {
  return { x: Math.min(start.x, end.x), y: Math.min(start.y, end.y), w: Math.abs(end.x - start.x), h: Math.abs(end.y - start.y) };
}

/** Bounds of handwritten strokes with the pen padding used by the writer. */
export function inkBounds(lines: number[][][], width: number): Rect {
  let left = Infinity;
  let top = Infinity;
  let right = -Infinity;
  let bottom = -Infinity;
  for (const line of lines) {
    for (const [x, y] of line) {
      left = Math.min(left, x);
      top = Math.min(top, y);
      right = Math.max(right, x);
      bottom = Math.max(bottom, y);
    }
  }
  if (!Number.isFinite(left)) return { x: 0, y: 0, w: 1, h: 1 };
  const pad = width + 3;
  return { x: left - pad, y: top - pad, w: Math.max(1, right - left + 2 * pad), h: Math.max(1, bottom - top + 2 * pad) };
}

/** The path of one smoothed stroke, as the writer and the editor both draw it. */
export function traceStroke(ctx: { moveTo(x: number, y: number): void; lineTo(x: number, y: number): void; bezierCurveTo(a: number, b: number, c: number, d: number, e: number, f: number): void }, line: number[][], begin: () => void): void {
  const first = line[0];
  if (!first) return;
  begin();
  ctx.moveTo(first[0], first[1]);
  if (line.length === 1) ctx.lineTo(first[0] + 0.01, first[1]);
  for (let index = 1; index < line.length - 1; index++) {
    const a = line[index];
    const c = line[index + 1];
    const mid = [(a[0] + c[0]) / 2, (a[1] + c[1]) / 2];
    const start = index === 1 ? first : [(line[index - 1][0] + a[0]) / 2, (line[index - 1][1] + a[1]) / 2];
    ctx.bezierCurveTo(start[0] + (2 / 3) * (a[0] - start[0]), start[1] + (2 / 3) * (a[1] - start[1]), mid[0] + (2 / 3) * (a[0] - mid[0]), mid[1] + (2 / 3) * (a[1] - mid[1]), mid[0], mid[1]);
  }
  const last = line[line.length - 1];
  ctx.lineTo(last[0], last[1]);
}

export function strokeAll(ctx: CanvasRenderingContext2D, lines: number[][][], width: number, color: string): void {
  ctx.strokeStyle = color;
  ctx.lineWidth = width;
  ctx.lineCap = "round";
  ctx.lineJoin = "round";
  for (const line of lines) {
    traceStroke(ctx, line, () => ctx.beginPath());
    ctx.stroke();
  }
}
