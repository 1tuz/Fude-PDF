import type { Rect, RenderInfo } from "../engine/types";
import type { PdfSpec } from "./pdfdocs";

/** PDF user-space rectangle to the displayed crop's top-down page coordinates. */
export function annotationRect(rect: number[], pageView: number[], spec: Pick<PdfSpec, "unit" | "crop">): Rect | null {
  if (rect.length !== 4 || pageView.length !== 4 || !rect.every(Number.isFinite) || !pageView.every(Number.isFinite) || !Number.isFinite(spec.unit) || spec.unit <= 0) return null;
  const [left, bottom, right, top] = [Math.min(rect[0],rect[2]), Math.min(rect[1],rect[3]), Math.max(rect[0],rect[2]), Math.max(rect[1],rect[3])];
  const x = (left-pageView[0])/spec.unit-spec.crop[0], y = (pageView[3]-top)/spec.unit-spec.crop[1];
  const x2=(right-pageView[0])/spec.unit-spec.crop[0], y2=(pageView[3]-bottom)/spec.unit-spec.crop[1];
  const startX=Math.max(0,x), startY=Math.max(0,y), endX=Math.min(spec.crop[2],x2), endY=Math.min(spec.crop[3],y2);
  return endX>startX && endY>startY ? {x:startX,y:startY,w:endX-startX,h:endY-startY} : null;
}

/** Destination indices are relative to the PDF.js source, not the current page order. */
export function targetPageIndex(renders: RenderInfo[], orderedIds: number[], sourceKey: string, index: number): number {
  const doc = sourceKey.startsWith("base:") ? 0 : sourceKey.startsWith("source:") ? Number(sourceKey.slice(7))+1 : NaN;
  if (!Number.isInteger(doc) || !Number.isInteger(index) || index < 0) return -1;
  return orderedIds.findIndex(id => renders.some(render => render.id === id && render.doc === doc && render.index === index));
}

export function allowedUrl(value: unknown): value is string {
  if (typeof value !== "string" || /[\u0000-\u0020\u007f]/.test(value)) return false;
  try { const url = new URL(value); return (url.protocol === "http:" || url.protocol === "https:") ? !!url.hostname : url.protocol === "mailto:" && !!url.pathname; } catch { return false; }
}

export interface AnnotationRecord extends Rect { id: number; kind: string }
/** An old PDF annotation is stale only when its matching editable object moved or disappeared. */
export function staleAnnotation(kind: string, rect: Rect, history: AnnotationRecord[], current: AnnotationRecord[]): boolean {
  const same = (item: AnnotationRecord) => item.kind === kind && Math.abs(item.x-rect.x)<2 && Math.abs(item.y-rect.y)<2 && Math.abs(item.w-rect.w)<2 && Math.abs(item.h-rect.h)<2;
  if (current.some(same)) return false;
  return history.some(same);
}
